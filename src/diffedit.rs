//! Edición a mano en el panel de cambios.
//!
//! El fichero se edita entero en memoria (las líneas del lado nuevo) junto con su alineación con
//! la versión de git: qué líneas siguen igual, cuáles se han quitado y cuáles se han añadido. Al
//! empezar es la del propio `git diff`; cada cambio recalcula solo el bloque que toca, así los
//! demás fragmentos conservan la forma que les dio git. De ahí sale otra vez el `FileDiff` que
//! dibuja el panel, sin llamar a git ni escribir en disco. Se guarda al terminar (Esc, clic
//! fuera, cerrar el panel) o con ⌘S, y nunca pisa sin avisar lo que haya cambiado otro (un
//! agente) mientras tanto.

use std::collections::HashMap;
use std::io::{self, Read, Seek, Write};
use std::path::Path;

use sha2::{Digest, Sha256};
use unicode_width::UnicodeWidthChar;

use crate::diff::{EditHunk, EditLine, FileDiff, Kind, Status};
use crate::source::Source;

/// Columnas de un tabulador (las mismas con las que dibuja el panel).
pub const TAB: usize = 4;
/// Líneas de contexto alrededor de cada cambio, como `git diff -U3`.
const CONTEXT: usize = 3;
/// Celdas, como mucho, de la tabla de la subsecuencia común (si no, se quita y se añade todo).
const MAX_LCS: usize = 1 << 20;
const MAX_UNDO: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    Automatic,
    Explicit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    /// La línea sigue igual (avanza en los dos lados).
    Eq,
    /// Solo está en la versión de git.
    Del,
    /// Solo está en la editada.
    Ins,
}

/// Posición en el texto: línea (desde 0) y byte dentro de ella.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up(usize),
    Down(usize),
    /// Al primer carácter que no es espacio; si ya está ahí, al principio.
    LineStart,
    LineEnd,
    FileStart,
    FileEnd,
}

/// Cómo se agrupan los cambios para deshacerlos: lo escrito seguido en una línea va junto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Type,
    Erase,
    Other,
}

struct Step {
    at: usize,
    removed: Vec<String>,
    inserted: Vec<String>,
    /// Los saltos de `removed` y de `inserted` (ver `Edit::crlf`).
    removed_crlf: Vec<bool>,
    inserted_crlf: Vec<bool>,
    before: (Pos, Option<Pos>),
    after: (Pos, Option<Pos>),
    group: Group,
    time: std::time::Instant,
}

#[derive(Debug, PartialEq)]
pub enum StartError {
    /// El diff no corresponde a lo que hay en disco: hay que recargarlo.
    Stale,
    /// Binario, borrado, demasiado grande o no es UTF-8.
    Unsupported,
    Io(String),
}

#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// Una segunda orden explícita de Guardar confirma esa versión concreta.
    Changed,
    Deleted,
    Io(String),
}

impl From<io::Error> for SaveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExternalVersion {
    Changed([u8; 32]),
    Deleted,
}

/// Se puede editar: tiene lado nuevo y es texto.
pub fn editable(f: &FileDiff) -> bool {
    f.source.is_some() && !f.binary && f.status != Status::Deleted
}

pub struct Edit {
    pub path: String,
    /// La versión de git (lado viejo), que no cambia.
    old: Vec<String>,
    /// La editada (lado nuevo). Siempre tiene al menos una línea.
    lines: Vec<String>,
    ops: Vec<Op>,
    /// Lo que git pone tras `@@ … @@`, por primera línea vieja de cada fragmento.
    contexts: HashMap<u32, String>,
    /// Cómo acaba cada línea de `lines`: con CRLF o solo con LF. Un fichero puede mezclarlos, y
    /// guardar no tiene que cambiar las líneas que no se han tocado. La última, si no acaba en
    /// salto, tiene aquí el que llevaría.
    crlf: Vec<bool>,
    /// La última línea acaba en salto.
    eol: bool,
    /// La última línea acaba en un CR suelto, sin LF.
    cr: bool,
    /// Lo que hay en disco (al empezar o al guardar por última vez).
    base: String,
    pub cur: Pos,
    pub anchor: Option<Pos>,
    /// Columna a la que vuelve al subir y bajar por líneas más cortas.
    goal: Option<usize>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    dirty: bool,
    /// La versión externa del último aviso. Solo Guardar puede confirmar esa versión.
    conflict: Option<ExternalVersion>,
    /// Lo que mete ⇥: un tabulador o los espacios que use el fichero.
    indent: String,
    /// Cambios desde la última consulta: (línea, cuántas había, cuántas hay).
    splices: Vec<(usize, usize, usize)>,
}

impl Edit {
    /// Empieza a editar el fichero del diff. Comprueba que el diff es de lo que hay en disco.
    pub fn start(f: &FileDiff, root: &Path) -> Result<Edit, StartError> {
        let Some(src) = f.source.as_ref().filter(|_| editable(f)) else { return Err(StartError::Unsupported) };
        let bytes = std::fs::read(root.join(&f.path)).map_err(|e| StartError::Io(e.to_string()))?;
        let base = String::from_utf8(bytes).map_err(|_| StartError::Unsupported)?;
        if base != src.text() {
            return Err(StartError::Stale);
        }
        let mut lines: Vec<String> = (1..=src.lines()).map(|n| src.line(n).to_string()).collect();
        let mut ops = Vec::with_capacity(lines.len() + f.removed as usize);
        let mut old = Vec::with_capacity(lines.len());
        let mut contexts = HashMap::new();
        // Índice (desde 0) de la siguiente línea nueva por alinear.
        let mut next = 0usize;
        for h in &f.hunks {
            let first = (h.new_first() as usize).saturating_sub(1).min(lines.len());
            while next < first {
                ops.push(Op::Eq);
                old.push(lines[next].clone());
                next += 1;
            }
            let mut key = 0;
            for l in &f.lines[h.first..h.end] {
                let text = f.text(l);
                if key == 0 && l.old > 0 {
                    key = l.old;
                }
                if l.kind == Kind::Del {
                    ops.push(Op::Del);
                    old.push(text.to_string());
                    continue;
                }
                if l.new as usize != next + 1 || lines.get(next).map(String::as_str) != Some(text) {
                    return Err(StartError::Stale);
                }
                if l.kind == Kind::Ctx {
                    ops.push(Op::Eq);
                    old.push(text.to_string());
                } else {
                    ops.push(Op::Ins);
                }
                next += 1;
            }
            contexts.insert(key, h.context.clone());
        }
        while next < lines.len() {
            ops.push(Op::Eq);
            old.push(lines[next].clone());
            next += 1;
        }
        if lines.is_empty() {
            lines.push(String::new());
            ops.push(Op::Ins);
        }
        Ok(Edit::new(f.path.clone(), old, lines, ops, contexts, base))
    }

    /// Edita un fichero cualquiera (el visor de ficheros): `path` absoluta y lo leído de disco.
    /// Sin diff, no se duplica el fichero ni se vuelve a alinear al teclear.
    pub fn plain(path: String, src: &Source) -> Edit {
        let mut lines: Vec<String> = (1..=src.lines()).map(|n| src.line(n).to_string()).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        Edit::new(path, Vec::new(), lines, Vec::new(), HashMap::new(), src.text().to_string())
    }

    fn new(
        path: String,
        old: Vec<String>,
        lines: Vec<String>,
        ops: Vec<Op>,
        contexts: HashMap<u32, String>,
        base: String,
    ) -> Edit {
        let bytes = base.as_bytes();
        let mut crlf: Vec<bool> = memchr::memchr_iter(b'\n', bytes).map(|i| i > 0 && bytes[i - 1] == b'\r').collect();
        crlf.resize(lines.len(), crlf.last().copied().unwrap_or(false));
        Edit {
            path,
            indent: guess_indent(&lines),
            old,
            lines,
            ops,
            contexts,
            crlf,
            eol: base.ends_with('\n') || base.is_empty(),
            cr: base.ends_with('\r'),
            base,
            cur: Pos::default(),
            anchor: None,
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
            conflict: None,
            splices: Vec::new(),
        }
    }

    /// Cuántas líneas tiene lo editado (al menos una).
    pub fn lines(&self) -> usize {
        self.lines.len()
    }

    /// Lo editado como `Source`, para dibujarlo (todas las líneas acaban en salto).
    pub fn source(&self, lang: &crate::syntax::Lang) -> Source {
        let mut text = self.lines.join("\n");
        text.push('\n');
        Source::new(text, lang)
    }

    /// Una pulsación suele cambiar un solo tramo. Si hay varios, sus posiciones se refieren
    /// a versiones intermedias que ya no tenemos: reconstruimos desde el texto final.
    pub fn update_source(&mut self, src: &mut Source, lang: &crate::syntax::Lang) -> bool {
        if self.splices.is_empty() {
            return false;
        }
        let updated = match self.splices.as_slice() {
            &[(at, gone, added)] => src.replace_lines(lang, at..at + gone, &self.lines[at..at + added]),
            _ => false,
        };
        if !updated {
            *src = self.source(lang);
        }
        self.splices.clear();
        true
    }

    /// Selecciona de `a` a `b` con el cursor en `b` (una coincidencia del buscador).
    pub fn select(&mut self, a: Pos, b: Pos) {
        self.anchor = Some(self.clamp(a));
        self.cur = self.clamp(b);
        self.goal = None;
    }

    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", String::as_str)
    }

    /// Hay cambios sin guardar.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Lo que había en disco al empezar o al guardar.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Lo editado desde la última llamada: (línea, cuántas había, cuántas hay).
    pub fn take_splices(&mut self) -> Vec<(usize, usize, usize)> {
        std::mem::take(&mut self.splices)
    }

    /// Selección ordenada, si no está vacía.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.cur).then(|| (a.min(self.cur), a.max(self.cur)))
    }

    pub fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len() - 1);
        let s = &self.lines[line];
        let mut col = p.col.min(s.len());
        while !s.is_char_boundary(col) {
            col -= 1;
        }
        Pos::new(line, col)
    }

    /// El `FileDiff` de lo editado, con los fragmentos de `f` que no se han tocado tal cual.
    pub fn file_diff(&self, f: &FileDiff) -> FileDiff {
        let n = self.ops.len();
        let (mut oc, mut nc) = (Vec::with_capacity(n + 1), Vec::with_capacity(n + 1));
        let (mut o, mut w) = (0usize, 0usize);
        for op in &self.ops {
            oc.push(o);
            nc.push(w);
            match op {
                Op::Eq => {
                    o += 1;
                    w += 1;
                },
                Op::Del => o += 1,
                Op::Ins => w += 1,
            }
        }
        oc.push(o);
        nc.push(w);
        // Cambios a menos de 2 × CONTEXT líneas van en el mismo fragmento, como en git.
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < n {
            if self.ops[i] == Op::Eq {
                i += 1;
                continue;
            }
            let s = i;
            while i < n && self.ops[i] != Op::Eq {
                i += 1;
            }
            match spans.last_mut() {
                Some(last) if s - last.1 <= 2 * CONTEXT => last.1 = i,
                _ => spans.push((s, i)),
            }
        }
        let mut hunks = Vec::with_capacity(spans.len());
        for (s, e) in spans {
            let (s, e) = (s.saturating_sub(CONTEXT), (e + CONTEXT).min(n));
            let (old_len, new_len) = (oc[e] - oc[s], nc[e] - nc[s]);
            let key = if old_len > 0 { oc[s] as u32 + 1 } else { 0 };
            let context = self.contexts.get(&key).cloned().unwrap_or_else(|| funcname(&self.old[..oc[s]]));
            let lines = (s..e)
                .map(|k| {
                    let (o, w) = (oc[k], nc[k]);
                    match self.ops[k] {
                        Op::Eq => {
                            EditLine { kind: Kind::Ctx, old: o as u32 + 1, new: w as u32 + 1, text: &self.lines[w] }
                        },
                        Op::Del => EditLine { kind: Kind::Del, old: o as u32 + 1, new: 0, text: &self.old[o] },
                        Op::Ins => EditLine { kind: Kind::Add, old: 0, new: w as u32 + 1, text: &self.lines[w] },
                    }
                })
                .collect();
            let new_start = if new_len == 0 { nc[s] } else { nc[s] + 1 } as u32;
            hunks.push(EditHunk { new_start, new_len: new_len as u32, context, lines });
        }
        // Para el visor, todas las líneas acaban en salto (también una última vacía).
        f.edited(self.source(f.lang), hunks)
    }

    // ───────────────────────── Cambios ─────────────────────────

    /// Cambia las líneas `a..b` por `with` y vuelve a alinear el bloque de cambios que tocan.
    fn splice(&mut self, a: usize, b: usize, with: Vec<String>, crlf: Vec<bool>) -> (Vec<String>, Vec<bool>) {
        let old_crlf = self.crlf.splice(a..b, crlf).collect();
        if self.ops.is_empty() {
            self.splices.push((a, b - a, with.len()));
            return (self.lines.splice(a..b, with).collect(), old_crlf);
        }
        let total = self.ops.len();
        let (mut l, mut r) = (total, total);
        let mut w = 0;
        for (i, &op) in self.ops.iter().enumerate() {
            if op == Op::Del {
                continue;
            }
            if w == a && l == total {
                l = i;
            }
            if w == b {
                r = i;
                break;
            }
            w += 1;
        }
        while l > 0 && self.ops[l - 1] != Op::Eq {
            l -= 1;
        }
        while r < total && self.ops[r] != Op::Eq {
            r += 1;
        }
        let (o0, n0) = self.counts(l);
        let (o1, n1) = self.counts(r);
        let k = with.len();
        let removed: Vec<String> = self.lines.splice(a..b, with).collect();
        let n1 = n1 + k - (b - a);
        let region = diff_lines(&self.old[o0..o1], &self.lines[n0..n1]);
        self.ops.splice(l..r, region);
        self.splices.push((a, b - a, k));
        (removed, old_crlf)
    }

    /// Líneas viejas y nuevas antes de `ops[upto]`.
    fn counts(&self, upto: usize) -> (usize, usize) {
        self.ops[..upto].iter().fold((0, 0), |(o, n), op| match op {
            Op::Eq => (o + 1, n + 1),
            Op::Del => (o + 1, n),
            Op::Ins => (o, n + 1),
        })
    }

    /// Cambia las líneas `a..b` por `new` como un paso que se puede deshacer. `crlf`: el salto de
    /// cada una de las nuevas.
    fn apply(
        &mut self,
        (a, b): (usize, usize),
        new: Vec<String>,
        crlf: Vec<bool>,
        cur: Pos,
        anchor: Option<Pos>,
        group: Group,
    ) {
        debug_assert_eq!(new.len(), crlf.len());
        if self.lines[a..b] != new[..] {
            let before = (self.cur, self.anchor);
            let (inserted, inserted_crlf) = (new.clone(), crlf.clone());
            let (removed, removed_crlf) = self.splice(a, b, new, crlf);
            self.push_step(Step {
                at: a,
                removed,
                inserted,
                removed_crlf,
                inserted_crlf,
                before,
                after: (cur, anchor),
                group,
                time: std::time::Instant::now(),
            });
            self.dirty = true;
        }
        self.cur = self.clamp(cur);
        self.anchor = anchor;
        self.goal = None;
    }

    /// Cambia el texto entre `from` y `to` por `text` y deja el cursor al final.
    fn replace(&mut self, from: Pos, to: Pos, text: &str, group: Group) {
        let normalized = text.contains('\r').then(|| text.replace("\r\n", "\n").replace('\r', "\n"));
        let text = normalized.as_deref().unwrap_or(text);
        let mut new: Vec<String> = text.split('\n').map(str::to_string).collect();
        let n = new.len();
        let last = new[n - 1].len();
        let cur = Pos::new(from.line + n - 1, if n == 1 { from.col + last } else { last });
        new[0].insert_str(0, &self.lines[from.line][..from.col]);
        new[n - 1].push_str(&self.lines[to.line][to.col..]);
        // Los saltos nuevos, como el de la línea en la que se escribe; el último ya estaba.
        let mut crlf = vec![self.crlf[from.line]; n];
        crlf[n - 1] = self.crlf[to.line];
        self.apply((from.line, to.line + 1), new, crlf, cur, None, group);
    }

    fn push_step(&mut self, s: Step) {
        self.redo.clear();
        if let Some(last) = self.undo.last_mut() {
            let single =
                s.removed.len() == 1 && s.inserted.len() == 1 && last.removed.len() == 1 && last.inserted.len() == 1;
            if s.group != Group::Other
                && s.group == last.group
                && s.time.duration_since(last.time) < std::time::Duration::from_secs(1)
                && single
                && last.at == s.at
                && last.after == s.before
                && s.before.1.is_none()
            {
                last.inserted = s.inserted;
                last.inserted_crlf = s.inserted_crlf;
                last.after = s.after;
                last.time = s.time;
                return;
            }
        }
        self.undo.push(s);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
    }

    fn sel_or_cur(&self) -> (Pos, Pos) {
        self.selection().unwrap_or((self.cur, self.cur))
    }

    /// Escribe (o pega) `text` en lugar de la selección.
    pub fn insert(&mut self, text: &str) {
        let (a, b) = self.sel_or_cur();
        let group = if text.contains(['\n', '\r']) || a != b { Group::Other } else { Group::Type };
        self.replace(a, b, text, group);
    }

    /// Pegado, sugerencia o transformación: un paso propio, incluso si es una sola letra.
    pub fn replace_selection(&mut self, text: &str) {
        let (a, b) = self.sel_or_cur();
        self.replace(a, b, text, Group::Other);
    }

    pub fn complete(&mut self, start: usize, end: usize, text: &str) {
        let l = self.cur.line;
        self.replace(Pos::new(l, start), Pos::new(l, end), text, Group::Other);
    }

    /// Rodea la selección o deja el cursor entre los dos signos.
    pub fn surround(&mut self, open: char, close: char) {
        let (a, b) = self.sel_or_cur();
        let text = self.text_between(a, b);
        let mut lines: Vec<_> = format!("{open}{text}{close}").split('\n').map(str::to_owned).collect();
        lines[0].insert_str(0, &self.lines[a.line][..a.col]);
        lines.last_mut().unwrap().push_str(&self.lines[b.line][b.col..]);
        let shift = |p: Pos| Pos::new(p.line, p.col + usize::from(p.line == a.line));
        let crlf = self.crlf[a.line..=b.line].to_vec();
        self.apply((a.line, b.line + 1), lines, crlf, shift(self.cur), self.anchor.map(shift), Group::Other);
    }

    pub fn erase_pair(&mut self) {
        let p = self.cur;
        self.replace(Pos::new(p.line, p.col - 1), Pos::new(p.line, p.col + 1), "", Group::Other);
    }

    fn selected_lines(&self) -> std::ops::Range<usize> {
        let (a, b) = self.sel_or_cur();
        a.line..b.line + usize::from(a.line == b.line || b.col != 0)
    }

    /// ⌥↑↓ mueve líneas. Con ⇧ deja una copia en el sitio.
    pub fn move_lines(&mut self, down: bool, duplicate: bool) {
        let range = self.selected_lines();
        let (a, b) = (range.start, range.end);
        let mut lines = self.lines[range.clone()].to_vec();
        let mut crlf = self.crlf[range].to_vec();
        let (from, to, offset) = match (duplicate, down) {
            (true, true) => (b, b, (b - a) as isize),
            (true, false) => (a, a, 0),
            (false, true) if b < self.lines.len() => {
                lines.insert(0, self.lines[b].clone());
                crlf.insert(0, self.crlf[b]);
                (a, b + 1, 1)
            },
            (false, false) if a > 0 => {
                lines.push(self.lines[a - 1].clone());
                crlf.push(self.crlf[a - 1]);
                (a - 1, b, -1)
            },
            _ => return,
        };
        let count = self.lines.len() + lines.len() - (to - from);
        let moved = |p: Pos| {
            let n = p.line.saturating_add_signed(offset);
            if n == count {
                Pos::new(n - 1, self.lines[b - 1].len())
            } else {
                Pos::new(n, p.col)
            }
        };
        self.apply((from, to), lines, crlf, moved(self.cur), self.anchor.map(moved), Group::Other);
    }

    pub fn toggle_comment(&mut self, marker: &str) {
        let range = self.selected_lines();
        let mut lines = self.lines[range.clone()].to_vec();
        let remove = lines.iter().any(|s| !s.trim().is_empty())
            && lines.iter().all(|s| s.trim().is_empty() || s.trim_start_matches([' ', '\t']).starts_with(marker));
        let (mut cur, mut anchor) = (self.cur, self.anchor);
        for (i, s) in range.clone().zip(&mut lines) {
            if s.trim().is_empty() && range.len() > 1 {
                continue;
            }
            let at = s.len() - s.trim_start_matches([' ', '\t']).len();
            let delta = if remove {
                let n = marker.len() + usize::from(s[at + marker.len()..].starts_with(' '));
                s.drain(at..at + n);
                -(n as isize)
            } else {
                s.insert_str(at, &format!("{marker} "));
                (marker.len() + 1) as isize
            };
            for p in std::iter::once(&mut cur).chain(anchor.iter_mut()) {
                if p.line == i && p.col >= at {
                    p.col = p.col.saturating_add_signed(delta).max(at);
                }
            }
        }
        let crlf = self.crlf[range.clone()].to_vec();
        self.apply((range.start, range.end), lines, crlf, cur, anchor, Group::Other);
    }

    pub fn open_line(&mut self, above: bool) {
        let i = self.cur.line;
        let s = &self.lines[i];
        let mut indent = s[..s.len() - s.trim_start_matches([' ', '\t']).len()].to_owned();
        if !above && s.trim_end().ends_with(['{', '(', '[']) {
            indent.push_str(&self.indent);
        }
        let at = i + usize::from(!above);
        let pos = Pos::new(at, indent.len());
        self.apply((at, at), vec![indent], vec![self.crlf[i]], pos, None, Group::Other);
    }

    pub fn indent_width(&self) -> usize {
        if self.indent == "\t" {
            TAB
        } else {
            self.indent.len()
        }
    }

    /// ⏎: con la sangría de la línea, y una más tras `{`, `(` o `[`.
    pub fn newline(&mut self) {
        let (a, b) = self.sel_or_cur();
        let line = &self.lines[a.line];
        let lead = line.len() - line.trim_start_matches([' ', '\t']).len();
        let base = line[..lead.min(a.col)].to_string();
        let opener = line[..a.col].trim_end().chars().next_back();
        let closer = self.lines[b.line][b.col..].trim_start().chars().next();
        let mut indent = base.clone();
        if matches!(opener, Some('{' | '(' | '[')) {
            indent.push_str(&self.indent);
        }
        let pair = matches!((opener, closer), (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']')));
        if pair {
            // {⏎} deja el cierre en su línea y el cursor en la de en medio.
            self.replace(a, b, &format!("\n{indent}\n{base}"), Group::Other);
            let mid = Pos::new(a.line + 1, indent.len());
            self.cur = mid;
            if let Some(s) = self.undo.last_mut() {
                s.after.0 = mid;
            }
        } else {
            self.replace(a, b, &format!("\n{indent}"), Group::Other);
        }
    }

    /// ⌫ (con ⌥, la palabra). En la sangría de espacios, hasta el tope anterior.
    pub fn backspace(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            return self.replace(a, b, "", Group::Other);
        }
        let c = self.cur;
        let from = if c.col > 0 {
            let line = &self.lines[c.line];
            let unit = self.indent.len();
            let col = if word {
                word_left(line, c.col)
            } else if self.indent != "\t" && line[..c.col].bytes().all(|b| b == b' ') {
                (c.col - 1) / unit * unit
            } else {
                prev_char(line, c.col)
            };
            Pos::new(c.line, col)
        } else if c.line > 0 {
            Pos::new(c.line - 1, self.lines[c.line - 1].len())
        } else {
            return;
        };
        self.replace(from, c, "", Group::Erase);
    }

    /// Suprimir (con ⌥, la palabra).
    pub fn delete(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            return self.replace(a, b, "", Group::Other);
        }
        let c = self.cur;
        let line = &self.lines[c.line];
        let to = if c.col < line.len() {
            Pos::new(c.line, if word { word_right(line, c.col) } else { next_char(line, c.col) })
        } else if c.line + 1 < self.lines.len() {
            Pos::new(c.line + 1, 0)
        } else {
            return;
        };
        self.replace(c, to, "", Group::Other);
    }

    /// ⌘⌫: hasta el principio de la línea.
    pub fn delete_line_start(&mut self) {
        if self.selection().is_some() || self.cur.col == 0 {
            return self.backspace(false);
        }
        let c = self.cur;
        self.replace(Pos::new(c.line, 0), c, "", Group::Other);
    }

    /// ⌃K: hasta el final de la línea (al final, junta la siguiente).
    pub fn kill_line_end(&mut self) {
        let c = self.cur;
        if c.col < self.lines[c.line].len() {
            let end = Pos::new(c.line, self.lines[c.line].len());
            self.replace(c, end, "", Group::Other);
        } else {
            self.delete(false);
        }
    }

    /// ⇥ y ⇧⇥: sangra la selección (o mete la sangría en el cursor) y la quita.
    pub fn indent(&mut self, out: bool) {
        let sel = self.selection();
        let multi = sel.is_some_and(|(a, b)| a.line != b.line);
        if !out && !multi {
            let text = if self.indent == "\t" {
                "\t".to_string()
            } else {
                let unit = self.indent.len();
                let (a, _) = self.sel_or_cur();
                " ".repeat(unit - display_col(&self.lines[a.line], a.col) % unit)
            };
            return self.insert(&text);
        }
        let (a, b) = self.sel_or_cur();
        let last = if b.line > a.line && b.col == 0 { b.line - 1 } else { b.line };
        let mut new = Vec::with_capacity(last + 1 - a.line);
        let mut shift = Vec::with_capacity(new.capacity());
        for l in &self.lines[a.line..=last] {
            if out {
                let n = if l.starts_with('\t') {
                    1
                } else {
                    (l.len() - l.trim_start_matches(' ').len()).min(self.indent.len().max(1))
                };
                new.push(l[n..].to_string());
                shift.push(-(n as isize));
            } else if l.is_empty() {
                new.push(String::new());
                shift.push(0);
            } else {
                new.push(format!("{}{l}", self.indent));
                shift.push(self.indent.len() as isize);
            }
        }
        let moved = |p: Pos| {
            if (a.line..=last).contains(&p.line) {
                let s = shift[p.line - a.line];
                Pos::new(p.line, (p.col as isize + s).max(0) as usize)
            } else {
                p
            }
        };
        let (cur, anchor) = (moved(self.cur), self.anchor.map(moved));
        let crlf = self.crlf[a.line..=last].to_vec();
        self.apply((a.line, last + 1), new, crlf, cur, anchor, Group::Other);
        self.cur = self.clamp(self.cur);
        self.anchor = self.anchor.map(|p| self.clamp(p));
    }

    /// El texto seleccionado, o la línea entera si no hay selección (como ⌘C en VS Code).
    pub fn copy(&self) -> String {
        match self.selection() {
            Some((a, b)) => self.text_between(a, b),
            None => format!("{}\n", self.lines[self.cur.line]),
        }
    }

    pub fn cut(&mut self) -> String {
        let text = self.copy();
        match self.selection() {
            Some((a, b)) => self.replace(a, b, "", Group::Other),
            None => {
                let l = self.cur.line;
                if self.lines.len() == 1 {
                    self.apply((0, 1), vec![String::new()], self.crlf.clone(), Pos::default(), None, Group::Other);
                } else {
                    let next = Pos::new(l.min(self.lines.len() - 2), 0);
                    self.apply((l, l + 1), Vec::new(), Vec::new(), next, None, Group::Other);
                }
            },
        }
        text
    }

    fn text_between(&self, a: Pos, b: Pos) -> String {
        if a.line == b.line {
            return self.lines[a.line][a.col..b.col].to_string();
        }
        let mut s = self.lines[a.line][a.col..].to_string();
        for l in &self.lines[a.line + 1..b.line] {
            s.push('\n');
            s.push_str(l);
        }
        s.push('\n');
        s.push_str(&self.lines[b.line][..b.col]);
        s
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.splice(s.at, s.at + s.inserted.len(), s.removed.clone(), s.removed_crlf.clone());
        self.cur = self.clamp(s.before.0);
        self.anchor = s.before.1.map(|p| self.clamp(p));
        self.goal = None;
        self.redo.push(s);
        self.dirty = !self.at_base();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.splice(s.at, s.at + s.removed.len(), s.inserted.clone(), s.inserted_crlf.clone());
        self.cur = self.clamp(s.after.0);
        self.anchor = s.after.1.map(|p| self.clamp(p));
        self.goal = None;
        self.undo.push(s);
        self.dirty = !self.at_base();
        true
    }

    // ───────────────────────── Cursor ─────────────────────────

    pub fn motion(&mut self, m: Motion, select: bool) {
        let c = self.cur;
        let sel = self.selection().filter(|_| !select);
        let line = &self.lines[c.line];
        let last = self.lines.len() - 1;
        let mut goal = None;
        let p = match m {
            Motion::Left => match sel {
                Some((a, _)) => a,
                None if c.col > 0 => Pos::new(c.line, prev_char(line, c.col)),
                None if c.line > 0 => Pos::new(c.line - 1, self.lines[c.line - 1].len()),
                None => c,
            },
            Motion::Right => match sel {
                Some((_, b)) => b,
                None if c.col < line.len() => Pos::new(c.line, next_char(line, c.col)),
                None if c.line < last => Pos::new(c.line + 1, 0),
                None => c,
            },
            Motion::WordLeft if c.col == 0 && c.line > 0 => Pos::new(c.line - 1, self.lines[c.line - 1].len()),
            Motion::WordLeft => Pos::new(c.line, word_left(line, c.col)),
            Motion::WordRight if c.col == line.len() && c.line < last => Pos::new(c.line + 1, 0),
            Motion::WordRight => Pos::new(c.line, word_right(line, c.col)),
            Motion::Up(k) | Motion::Down(k) => {
                let up = matches!(m, Motion::Up(_));
                let g = self.goal.unwrap_or_else(|| display_col(line, c.col));
                goal = Some(g);
                if up && c.line == 0 {
                    goal = None;
                    Pos::new(0, 0)
                } else if !up && c.line == last {
                    goal = None;
                    Pos::new(last, line.len())
                } else {
                    let t = if up { c.line.saturating_sub(k) } else { (c.line + k).min(last) };
                    Pos::new(t, byte_at(&self.lines[t], g as f32))
                }
            },
            Motion::LineStart => {
                let first = line.len() - line.trim_start().len();
                Pos::new(c.line, if c.col == first { 0 } else { first })
            },
            Motion::LineEnd => Pos::new(c.line, line.len()),
            Motion::FileStart => Pos::new(0, 0),
            Motion::FileEnd => Pos::new(last, self.lines[last].len()),
        };
        self.anchor = if select { Some(self.anchor.unwrap_or(c)) } else { None };
        self.cur = p;
        self.goal = goal;
    }

    /// Clic: pone el cursor (con ⇧, alarga la selección).
    pub fn place(&mut self, p: Pos, select: bool) {
        let p = self.clamp(p);
        self.anchor = if select { Some(self.anchor.unwrap_or(self.cur)) } else { Some(p) };
        self.cur = p;
        self.goal = None;
    }

    /// Arrastre: mueve el cursor y deja el ancla donde estaba.
    pub fn drag(&mut self, p: Pos) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cur);
        }
        self.cur = self.clamp(p);
        self.goal = None;
    }

    /// Doble clic: la palabra (o el hueco, o los signos) bajo el cursor.
    pub fn select_word(&mut self, p: Pos) {
        let p = self.clamp(p);
        let s = &self.lines[p.line];
        let Some(k) = s[p.col..].chars().next().or_else(|| s[..p.col].chars().next_back()).map(class) else {
            return self.place(p, false);
        };
        let mut a = p.col;
        while let Some(c) = s[..a].chars().next_back().filter(|&c| class(c) == k) {
            a -= c.len_utf8();
        }
        let mut b = p.col;
        while let Some(c) = s[b..].chars().next().filter(|&c| class(c) == k) {
            b += c.len_utf8();
        }
        self.anchor = Some(Pos::new(p.line, a));
        self.cur = Pos::new(p.line, b);
        self.goal = None;
    }

    /// Triple clic: la línea entera, con su salto.
    pub fn select_line(&mut self, line: usize) {
        let l = line.min(self.lines.len() - 1);
        self.anchor = Some(Pos::new(l, 0));
        self.cur = if l + 1 < self.lines.len() { Pos::new(l + 1, 0) } else { Pos::new(l, self.lines[l].len()) };
        self.goal = None;
    }

    pub fn select_all(&mut self) {
        let last = self.lines.len() - 1;
        self.anchor = Some(Pos::default());
        self.cur = Pos::new(last, self.lines[last].len());
        self.goal = None;
    }

    // ───────────────────────── Disco ─────────────────────────

    /// Lo que va en disco detrás de la línea `i`.
    fn ending(&self, i: usize) -> &'static str {
        match (self.eol || i + 1 < self.lines.len(), self.crlf[i]) {
            (true, true) => "\r\n",
            (true, false) => "\n",
            (false, _) if self.cr => "\r",
            (false, _) => "",
        }
    }

    fn at_base(&self) -> bool {
        if self.base.is_empty() {
            return self.lines.len() == 1 && self.lines[0].is_empty();
        }
        // Al deshacer o rehacer, compara con el formato de disco sin juntar todo el fichero.
        let mut rest = self.base.as_str();
        for (i, line) in self.lines.iter().enumerate() {
            let tail = rest.strip_prefix(line.as_str()).and_then(|r| r.strip_prefix(self.ending(i)));
            let Some(tail) = tail else { return false };
            rest = tail;
        }
        rest.is_empty()
    }

    /// Lo editado, tal como se guardaría.
    pub fn disk_text(&self) -> String {
        let mut s = String::with_capacity(self.lines.iter().map(|l| l.len() + 2).sum());
        for (i, line) in self.lines.iter().enumerate() {
            s.push_str(line);
            s.push_str(self.ending(i));
        }
        s
    }

    /// Guarda en `root`/ruta. `Ok(false)` si no había nada que guardar. Si el fichero ha cambiado
    /// en disco desde que se leyó, pide confirmación para esa versión concreta.
    pub fn save(&mut self, root: &Path, mode: SaveMode) -> Result<bool, SaveError> {
        self.save_under(root, &root.join(&self.path), mode)
    }

    /// Para un fichero abierto directamente, la referencia es su propia carpeta. En
    /// Windows puede estar en otra unidad o en un recurso compartido. Se conserva la
    /// ruta de disco original, aunque no sea representable como texto UTF-8.
    pub fn save_file(&mut self, path: &Path, mode: SaveMode) -> Result<bool, SaveError> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        self.save_under(parent, path, mode)
    }

    fn save_under(&mut self, root: &Path, path: &Path, mode: SaveMode) -> Result<bool, SaveError> {
        if !self.dirty {
            return Ok(false);
        }
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).canonicalize()?;
        if !parent.starts_with(root.canonicalize()?) {
            return Err(SaveError::Io("path escapes repository root".into()));
        }
        let name = path.file_name().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let target = parent.join(name);
        let text = self.disk_text();
        match target.symlink_metadata() {
            Ok(meta) if meta.is_file() => self.write_existing(&target, &text, mode)?,
            Ok(_) => return Err(SaveError::Io("refusing to write through symlink or non-regular file".into())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !self.confirmed(ExternalVersion::Deleted, mode) {
                    return Err(SaveError::Deleted);
                }
                // Otro editor puede haberlo vuelto a crear después del aviso.
                let mut tmp = tempfile::NamedTempFile::new_in(&parent)?;
                tmp.write_all(text.as_bytes())?;
                tmp.persist_noclobber(&target).map_err(|e| e.error)?;
            },
            Err(e) => return Err(e.into()),
        }
        // La siguiente tecla no se agrupa con la última anterior a ⌘S.
        if let Some(step) = self.undo.last_mut() {
            step.group = Group::Other;
        }
        self.base = text;
        self.dirty = false;
        self.conflict = None;
        Ok(true)
    }

    fn confirmed(&mut self, version: ExternalVersion, mode: SaveMode) -> bool {
        self.conflict.replace(version) == Some(version) && mode == SaveMode::Explicit
    }

    fn write_existing(&mut self, path: &Path, text: &str, mode: SaveMode) -> Result<(), SaveError> {
        let mut options = std::fs::File::options();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(path)?;
        // El fichero puede haber crecido mientras se editaba. No cargarlo sin límite
        // ni interpretar un fallo de lectura como permiso para sobrescribirlo.
        let limit = (32 << 20).max(self.base.len());
        let mut disk = Vec::new();
        (&mut file).take(limit as u64 + 1).read_to_end(&mut disk)?;
        if disk.len() > limit {
            self.conflict = None;
            return Err(SaveError::Io(crate::i18n::t(crate::i18n::S::PeekUnreadable).into()));
        }
        if disk != self.base.as_bytes() {
            let version = ExternalVersion::Changed(Sha256::digest(&disk).into());
            if !self.confirmed(version, mode) {
                return Err(SaveError::Changed);
            }
        }
        #[cfg(unix)]
        if replace_file(path, &file, text.as_bytes())? {
            return Ok(());
        }
        rewrite(path, &disk, text.as_bytes(), |bytes| {
            file.rewind()?;
            file.write_all(bytes)?;
            file.set_len(bytes.len() as u64)?;
            file.sync_data()
        })
    }
}

/// Cambia el fichero por otro ya escrito, de una vez: si el disco se llena o se corta a medias,
/// sigue el de antes. `Ok(false)` si así se perdería algo suyo (enlaces duros, el dueño, atributos)
/// o si la carpeta no deja crear otro: entonces hay que escribir sobre él (`rewrite`).
#[cfg(unix)]
fn replace_file(path: &Path, file: &std::fs::File, bytes: &[u8]) -> Result<bool, SaveError> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    let Some(dir) = path.parent().filter(|_| meta.nlink() == 1) else { return Ok(false) };
    let Ok(mut tmp) = tempfile::Builder::new().prefix(".midterm-").tempfile_in(dir) else { return Ok(false) };
    // En macOS, `copy` se lleva también los atributos extendidos y las listas de acceso.
    #[cfg(target_os = "macos")]
    if std::fs::copy(path, tmp.path()).is_err() {
        return Ok(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let attributes = rustix::fs::flistxattr_query(file);
        if !matches!(attributes, Ok(0) | Err(rustix::io::Errno::NOTSUP))
            || tmp.as_file().set_permissions(meta.permissions()).is_err()
        {
            return Ok(false);
        }
    }
    let owner = |m: &std::fs::Metadata| (m.uid(), m.gid(), m.mode());
    if owner(&tmp.as_file().metadata()?) != owner(&meta) {
        return Ok(false);
    }
    tmp.write_all(bytes)?;
    tmp.as_file().set_len(bytes.len() as u64)?;
    rustix::fs::fsync(tmp.as_file()).map_err(io::Error::from)?;
    // Lo que se ha comparado antes tiene que ser lo que se sustituye.
    let same = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec());
    if path.symlink_metadata().map(|m| same(&m)).ok() != Some(same(&meta)) {
        return Err(SaveError::Changed);
    }
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(true)
}

/// Escribe sobre el propio fichero, con una copia de lo que había (`disk`) hasta que esté entero.
/// Si falla, lo deja como estaba; si tampoco puede, la copia se queda y el error dice dónde.
fn rewrite(
    path: &Path,
    disk: &[u8],
    text: &[u8],
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<(), SaveError> {
    let copy = crate::rescue::keep(path, disk)?;
    if let Err(error) = write(text) {
        if write(disk).is_err() {
            return Err(SaveError::Io(crate::i18n::tf(crate::i18n::S::DiffOriginalKept, &[&error, &copy.display()])));
        }
        let _ = std::fs::remove_file(copy);
        return Err(error.into());
    }
    let _ = std::fs::remove_file(copy);
    Ok(())
}

/// Alineación de dos tramos de líneas: lo común al principio y al final, y en medio la
/// subsecuencia común más larga. En cada bloque de cambios, primero lo quitado (como git).
fn diff_lines(old: &[String], new: &[String]) -> Vec<Op> {
    let mut pre = 0;
    while pre < old.len() && pre < new.len() && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < old.len() - pre && suf < new.len() - pre && old[old.len() - 1 - suf] == new[new.len() - 1 - suf] {
        suf += 1;
    }
    let (a, b) = (&old[pre..old.len() - suf], &new[pre..new.len() - suf]);
    let mut ops = vec![Op::Eq; pre];
    if a.is_empty() || b.is_empty() || (a.len() + 1) * (b.len() + 1) > MAX_LCS {
        ops.extend(std::iter::repeat_n(Op::Del, a.len()));
        ops.extend(std::iter::repeat_n(Op::Ins, b.len()));
    } else {
        let w = b.len() + 1;
        let mut dp = vec![0u32; (a.len() + 1) * w];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * w + j] =
                    if a[i] == b[j] { dp[(i + 1) * w + j + 1] + 1 } else { dp[(i + 1) * w + j].max(dp[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push(Op::Eq);
                i += 1;
                j += 1;
            } else if j == b.len() || (i < a.len() && dp[(i + 1) * w + j] >= dp[i * w + j + 1]) {
                ops.push(Op::Del);
                i += 1;
            } else {
                ops.push(Op::Ins);
                j += 1;
            }
        }
    }
    ops.extend(std::iter::repeat_n(Op::Eq, suf));
    let mut i = 0;
    while i < ops.len() {
        if ops[i] == Op::Eq {
            i += 1;
            continue;
        }
        let s = i;
        while i < ops.len() && ops[i] != Op::Eq {
            i += 1;
        }
        let dels = ops[s..i].iter().filter(|&&o| o == Op::Del).count();
        ops[s..s + dels].fill(Op::Del);
        ops[s + dels..i].fill(Op::Ins);
    }
    ops
}

/// La «función» de un fragmento nuevo, como la busca git por defecto: la última línea anterior
/// que empieza por letra, `_` o `$`.
fn funcname(old: &[String]) -> String {
    let Some(l) = old.iter().rev().find(|l| l.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$'))
    else {
        return String::new();
    };
    let l = l.trim_end();
    let mut end = l.len().min(80);
    while !l.is_char_boundary(end) {
        end -= 1;
    }
    l[..end].to_string()
}

/// Un tabulador si el fichero sangra con tabuladores; si no, la sangría más pequeña que use.
fn guess_indent(lines: &[String]) -> String {
    let (mut tabs, mut spaces, mut unit) = (0, 0, usize::MAX);
    for l in lines.iter().take(5000) {
        if l.starts_with('\t') {
            tabs += 1;
        } else if l.starts_with(' ') && !l.trim().is_empty() {
            spaces += 1;
            let n = l.len() - l.trim_start_matches(' ').len();
            if n >= 2 {
                unit = unit.min(n);
            }
        }
    }
    if tabs > spaces {
        "\t".into()
    } else {
        " ".repeat(if unit == usize::MAX { 4 } else { unit.min(8) })
    }
}

fn width(c: char, col: usize) -> usize {
    if c == '\t' {
        TAB - col % TAB
    } else {
        c.width().unwrap_or(0)
    }
}

/// Columna en pantalla del byte `byte` (tabuladores y caracteres anchos incluidos).
pub fn display_col(s: &str, byte: usize) -> usize {
    let mut col = 0;
    for (i, c) in s.char_indices() {
        if i >= byte {
            break;
        }
        col += width(c, col);
    }
    col
}

/// El byte más cercano a la columna `x` (con decimales: un clic a media celda).
pub fn byte_at(s: &str, x: f32) -> usize {
    let mut col = 0;
    for (i, c) in s.char_indices() {
        let w = width(c, col);
        if col as f32 + w as f32 / 2.0 > x {
            return i;
        }
        col += w;
    }
    s.len()
}

fn class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        0
    } else if c.is_whitespace() {
        1
    } else {
        2
    }
}

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

/// Al principio de la palabra (o del grupo de signos) anterior, saltando espacios.
fn word_left(s: &str, mut i: usize) -> usize {
    while let Some(c) = s[..i].chars().next_back().filter(|&c| class(c) == 1) {
        i -= c.len_utf8();
    }
    if let Some(k) = s[..i].chars().next_back().map(class) {
        while let Some(c) = s[..i].chars().next_back().filter(|&c| class(c) == k) {
            i -= c.len_utf8();
        }
    }
    i
}

fn word_right(s: &str, mut i: usize) -> usize {
    while let Some(c) = s[i..].chars().next().filter(|&c| class(c) == 1) {
        i += c.len_utf8();
    }
    if let Some(k) = s[i..].chars().next().map(class) {
        while let Some(c) = s[i..].chars().next().filter(|&c| class(c) == k) {
            i += c.len_utf8();
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::from_unified;
    use std::path::PathBuf;

    const DIFF: &str = "diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -7,7 +7,7 @@
 l7
 l8
 l9
-l10
+NUEVA 10
 l11
 l12
 l13
@@ -22,7 +22,7 @@
 l22
 l23
 l24
-l25
+NUEVA 25
 l26
 l27
 l28
";

    fn source() -> String {
        (1..=30).map(|i| if i == 10 || i == 25 { format!("NUEVA {i}\n") } else { format!("l{i}\n") }).collect()
    }

    /// Un repositorio de mentira en una carpeta temporal, con `a.txt` en disco.
    fn setup(name: &str) -> (PathBuf, FileDiff) {
        let root = std::env::temp_dir().join(format!("midterm-diffedit-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), source()).unwrap();
        let src = source();
        let mut set = from_unified(DIFF, &[("a.txt", &src)]);
        (root, set.files.remove(0))
    }

    /// (tipo, texto) de cada línea del diff.
    fn shape(f: &FileDiff) -> Vec<(Kind, String)> {
        f.lines.iter().map(|l| (l.kind, f.text(l).to_string())).collect()
    }

    #[test]
    fn untouched_file_keeps_git_hunks() {
        let (root, f) = setup("same");
        let e = Edit::start(&f, &root).unwrap();
        let again = e.file_diff(&f);
        assert_eq!(shape(&again), shape(&f));
        assert_eq!(again.hunks.len(), 2);
        assert_eq!(again.hunks[1].new_start, 22);
    }

    #[test]
    fn editing_a_context_line_and_back() {
        let (root, f) = setup("ctx");
        let mut e = Edit::start(&f, &root).unwrap();
        // l12 (línea 12, índice 11) pasa a ser un cambio dentro del primer fragmento.
        e.place(Pos::new(11, 3), false);
        e.insert("!");
        let g = e.file_diff(&f);
        let s = shape(&g);
        assert!(s.contains(&(Kind::Del, "l12".into())) && s.contains(&(Kind::Add, "l12!".into())));
        assert_eq!(g.hunks.len(), 2);
        assert_eq!((g.added, g.removed), (3, 3));
        // El otro fragmento no cambia.
        assert_eq!(g.hunks[1].new_start, 22);
        // Al borrarlo vuelve a ser como antes.
        e.backspace(false);
        assert_eq!(shape(&e.file_diff(&f)), shape(&f));
        assert!(!e.undo.is_empty());
    }

    #[test]
    fn far_edit_makes_a_new_hunk_and_undo_redo() {
        let (root, f) = setup("far");
        let mut e = Edit::start(&f, &root).unwrap();
        e.place(Pos::new(0, 2), false);
        e.newline();
        e.insert("hola");
        let g = e.file_diff(&f);
        assert_eq!(g.hunks.len(), 3);
        assert_eq!(e.line(0), "l1");
        assert_eq!(e.line(1), "hola");
        assert_eq!(e.cur, Pos::new(1, 4));
        assert!(e.dirty());
        // Deshacer lo escrito y el salto; rehacer los dos.
        assert!(e.undo());
        assert!(e.undo());
        assert!(!e.dirty());
        assert_eq!(shape(&e.file_diff(&f)), shape(&f));
        assert!(e.redo() && e.redo());
        assert_eq!(e.line(1), "hola");
    }

    #[test]
    fn saves_without_clobbering_changes_on_disk() {
        let (root, f) = setup("save");
        let mut e = Edit::start(&f, &root).unwrap();
        assert_eq!(e.save(&root, SaveMode::Explicit), Ok(false));
        e.place(Pos::new(0, 0), false);
        e.insert("# ");
        assert_eq!(e.save(&root, SaveMode::Explicit), Ok(true));
        let disk = std::fs::read_to_string(root.join("a.txt")).unwrap();
        assert!(disk.starts_with("# l1\nl2\n") && disk.ends_with("l30\n"));
        // Otro lo cambia: la primera vez no se guarda; la segunda, sí.
        e.insert("x");
        std::fs::write(root.join("a.txt"), "otro\n").unwrap();
        assert_eq!(e.save(&root, SaveMode::Explicit), Err(SaveError::Changed));
        assert_eq!(e.save(&root, SaveMode::Automatic), Err(SaveError::Changed));
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "otro\n");
        std::fs::write(root.join("a.txt"), "otro cambio\n").unwrap();
        assert_eq!(e.save(&root, SaveMode::Explicit), Err(SaveError::Changed));
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "otro cambio\n");
        assert_eq!(e.save(&root, SaveMode::Explicit), Ok(true));
        assert!(std::fs::read_to_string(root.join("a.txt")).unwrap().starts_with("# xl1\n"));
        // Con el disco distinto del diff, no se empieza a editar.
        assert!(matches!(Edit::start(&f, &root), Err(StartError::Stale)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saves_pastes_and_new_edits_bound_history() {
        let (root, f) = setup("history");
        let mut e = Edit::start(&f, &root).unwrap();
        e.insert("a");
        e.insert("b");
        e.save(&root, SaveMode::Explicit).unwrap();
        e.insert("c");
        e.replace_selection("paste");
        assert!(e.undo());
        assert_eq!(e.line(0), "abcl1");
        assert!(e.undo());
        assert!(!e.dirty());
        assert_eq!(e.line(0), "abl1");
        assert!(e.redo() && e.undo());
        e.insert("z");
        assert!(!e.can_redo());
        assert!(e.undo());
        assert_eq!(e.line(0), "abl1");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn line_shortcuts_restore_selection() {
        let src = Source::new("one\n  dos\n  三\nlast\n".into(), crate::syntax::detect("a.ts"));
        let mut e = Edit::plain("a.ts".into(), &src);
        e.select(Pos::new(1, 0), Pos::new(3, 0));
        e.toggle_comment("//");
        assert_eq!((e.line(1), e.line(2), e.line(3)), ("  // dos", "  // 三", "last"));
        e.toggle_comment("//");
        e.move_lines(false, false);
        assert_eq!((e.line(0), e.line(1), e.line(2)), ("  dos", "  三", "one"));
        let selection = e.selection();
        assert!(e.undo() && e.redo());
        assert_eq!(e.selection(), selection);
        e.move_lines(true, true);
        assert_eq!(e.copy(), "  dos\n  三\n");
        assert_eq!(e.lines(), 6);
        assert!(e.undo());
        e.surround('(', ')');
        assert_eq!(e.copy(), "  dos\n  三\n");
        assert!(e.undo() && e.redo());
        assert_eq!(e.copy(), "  dos\n  三\n");
    }

    #[test]
    fn editing_keys() {
        let (root, f) = setup("keys");
        let mut e = Edit::start(&f, &root).unwrap();
        e.place(Pos::new(2, 2), false);
        e.insert("{}");
        e.motion(Motion::Left, false);
        e.newline();
        // {⏎}: el cierre baja y el cursor queda sangrado entre los dos.
        assert_eq!((e.line(2), e.line(3), e.line(4)), ("l3{", "    ", "}"));
        assert_eq!(e.cur, Pos::new(3, 4));
        e.backspace(false);
        assert_eq!(e.line(3), "");
        e.motion(Motion::Up(1), false);
        assert_eq!(e.cur, Pos::new(2, 0));
        e.motion(Motion::LineEnd, true);
        assert_eq!(e.selection(), Some((Pos::new(2, 0), Pos::new(2, 3))));
        assert_eq!(e.cut(), "l3{");
        assert_eq!(e.line(2), "");
        e.select_word(Pos::new(5, 1));
        assert_eq!(e.copy(), "l4");
        e.indent(false);
        assert_eq!(e.line(5), "    ");
        e.select_all();
        e.indent(false);
        assert!(e.line(0).starts_with("    l1"));
        e.indent(true);
        assert_eq!(e.line(0), "l1");
    }

    #[test]
    fn untracked_file() {
        let root = std::env::temp_dir().join(format!("midterm-diffedit-new-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("n.rs"), "").unwrap();
        let diff = "diff --git a/n.rs b/n.rs\nnew file mode 100644\n";
        let mut set = from_unified(diff, &[("n.rs", "")]);
        let f = set.files.remove(0);
        let mut e = Edit::start(&f, &root).unwrap();
        e.insert("fn main() {}");
        let g = e.file_diff(&f);
        assert_eq!(shape(&g), vec![(Kind::Add, "fn main() {}".to_string())]);
        assert_eq!(e.save(&root, SaveMode::Explicit), Ok(true));
        assert_eq!(std::fs::read_to_string(root.join("n.rs")).unwrap(), "fn main() {}\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_compares_the_exact_disk_format() {
        let texts = ["", "uno", "uno\n", "uno\n\n", "uno\r\ndos", "uno\r\ndos\r\n", "uno\r\ndos\n", "uno\ndos\r"];
        for text in texts {
            let src = Source::new(text.into(), &crate::syntax::PLAIN);
            let mut edit = Edit::plain("a.txt".into(), &src);
            edit.replace_selection("café\r\n🙂\r");
            assert!(edit.undo());
            assert!(!edit.dirty());
            assert!(text.is_empty() || edit.disk_text() == text);
            assert!(edit.redo());
            assert!(edit.dirty());
            assert_eq!(edit.line(1), "🙂");
        }
    }

    #[test]
    fn a_deleted_file_needs_confirmation_and_a_replacement_gets_a_new_warning() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("deleted.txt");
        let src = Source::new("one".into(), &crate::syntax::PLAIN);
        let mut edit = Edit::plain("deleted.txt".into(), &src);
        edit.insert("new ");
        for _ in 0..2 {
            assert_eq!(edit.save_file(&path, SaveMode::Automatic), Err(SaveError::Deleted));
            assert!(!path.exists());
        }
        std::fs::write(&path, "other").unwrap();
        assert_eq!(edit.save_file(&path, SaveMode::Explicit), Err(SaveError::Changed));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(edit.save_file(&path, SaveMode::Explicit), Err(SaveError::Deleted));
        assert!(edit.dirty());
        assert_eq!(edit.save_file(&path, SaveMode::Explicit), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new one");
        assert!(!edit.dirty());
    }

    #[test]
    fn writing_a_shorter_file_updates_the_original_and_removes_trailing_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("one");
        let second = root.path().join("two");
        std::fs::write(&path, "original").unwrap();
        std::fs::hard_link(&path, &second).unwrap();
        let src = Source::new("original".into(), &crate::syntax::PLAIN);
        let mut edit = Edit::plain("one".into(), &src);
        edit.select(Pos::new(0, 0), Pos::new(0, 8));
        edit.replace_selection("x");
        assert_eq!(edit.save(root.path(), SaveMode::Explicit), Ok(true));
        assert_eq!(std::fs::read(second).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn saving_replaces_the_file_at_once_and_keeps_its_attributes() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("run.sh");
        std::fs::write(&path, "original").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        let before = path.metadata().unwrap();
        // Quien lo tuviera abierto conserva el de antes entero: nunca hay uno a medias.
        let mut open = std::fs::File::open(&path).unwrap();
        let mut edit = Edit::plain("run.sh".into(), &Source::new("original".into(), &crate::syntax::PLAIN));
        edit.insert("new ");
        assert_eq!(edit.save(root.path(), SaveMode::Explicit), Ok(true));
        let after = path.metadata().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new original");
        let mut old = String::new();
        open.read_to_string(&mut old).unwrap();
        assert_eq!(old, "original");
        assert_ne!(before.ino(), after.ino());
        assert_eq!((before.mode(), before.uid(), before.gid()), (after.mode(), after.uid(), after.gid()));
        // Con atributos extendidos, también (en Linux, escribiendo en su sitio).
        let attribute = "user.midterm.test";
        let set = rustix::fs::setxattr(&path, attribute, b"x", rustix::fs::XattrFlags::empty());
        edit.insert("more ");
        assert_eq!(edit.save(root.path(), SaveMode::Explicit), Ok(true));
        assert_eq!(std::fs::read(&path).unwrap(), b"new more original");
        if set.is_ok() {
            let mut value = [0u8; 8];
            assert_eq!(rustix::fs::getxattr(&path, attribute, &mut value[..]), Ok(1));
        }
        // Una carpeta en la que no se pueden crear ficheros no impide guardar.
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        edit.insert("and more ");
        let saved = edit.save(root.path(), SaveMode::Explicit);
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(saved, Ok(true));
        assert_eq!(std::fs::read(&path).unwrap(), b"new more and more original");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_rewrite_leaves_the_original_or_a_copy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("full.txt");
        let full = || io::Error::from(io::ErrorKind::StorageFull);
        let copies = || {
            let all = std::fs::read_dir(crate::rescue::dir()).into_iter().flatten().flatten().map(|e| e.path());
            all.filter(|p| p.to_string_lossy().ends_with("-full.txt")).collect::<Vec<_>>()
        };
        // Se llena a medias pero lo de antes vuelve a caber.
        let mut disk = b"original".to_vec();
        let result = rewrite(&path, b"original", b"much longer text", |bytes| {
            disk = bytes[..bytes.len().min(8)].to_vec();
            if bytes.len() > 8 {
                Err(full())
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(full().into()));
        assert_eq!(disk, b"original");
        assert!(copies().is_empty());
        // Ya no se puede escribir nada: queda la copia, y el aviso dice dónde.
        let Err(SaveError::Io(message)) = rewrite(&path, b"original", b"new", |_| Err(full())) else { panic!() };
        let kept = copies();
        assert_eq!(kept.len(), 1);
        assert!(message.contains(kept[0].to_str().unwrap()), "{message}");
        assert_eq!(std::fs::read(&kept[0]).unwrap(), b"original");
        std::fs::remove_file(&kept[0]).unwrap();
    }

    #[test]
    fn repository_save_stays_inside_the_original_root() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let outside = parent.path().join("outside.txt");
        std::fs::write(&outside, "original").unwrap();
        let src = Source::new("original".into(), &crate::syntax::PLAIN);
        let mut edit = Edit::plain("../outside.txt".into(), &src);
        edit.insert("new");
        for mode in [SaveMode::Automatic, SaveMode::Explicit, SaveMode::Explicit] {
            assert!(matches!(edit.save(&root, mode), Err(SaveError::Io(_))));
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "original");
        std::fs::remove_file(&outside).unwrap();
        for _ in 0..2 {
            assert!(matches!(edit.save(&root, SaveMode::Explicit), Err(SaveError::Io(_))));
        }
        assert!(!outside.exists());
        assert!(edit.dirty());
    }

    #[cfg(unix)]
    #[test]
    fn standalone_save_keeps_original_names_and_rejects_replaced_links() {
        let root = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            root.path().join(std::ffi::OsStr::from_bytes(b"notes-\xff.txt"))
        };
        #[cfg(target_os = "macos")]
        let path = root.path().join("notas-ñ.txt");
        let other = root.path().join("other.txt");
        let src = Source::new("original".into(), &crate::syntax::PLAIN);
        std::fs::write(&path, "original").unwrap();
        let mut edit = Edit::plain(path.to_string_lossy().into_owned(), &src);
        edit.insert("new ");
        assert_eq!(edit.save_file(&path, SaveMode::Automatic), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new original");
        std::fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        edit.insert("more ");
        assert!(matches!(edit.save_file(&path, SaveMode::Explicit), Err(SaveError::Io(_))));
        assert_eq!(std::fs::read_to_string(other).unwrap(), "new original");
    }

    #[test]
    fn plain_file_keeps_line_endings() {
        let root = std::env::temp_dir().join(format!("midterm-diffedit-plain-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("w.txt");
        std::fs::write(&path, "uno\r\ndos\r\n").unwrap();
        let lang = crate::syntax::detect("w.txt");
        let src = Source::new(std::fs::read_to_string(&path).unwrap(), lang);
        let mut e = Edit::plain(path.to_string_lossy().into_owned(), &src);
        assert_eq!((e.lines(), e.line(1)), (2, "dos"));
        e.place(Pos::new(1, 3), false);
        e.insert("!");
        assert_eq!(e.source(lang).line(2), "dos!");
        assert_eq!(e.save_file(&path, SaveMode::Explicit), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\r\ndos!\r\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mixed_line_endings_only_change_where_edited() {
        let text = "a\nb\nc\r\nd\ne\n";
        let src = Source::new(text.into(), &crate::syntax::PLAIN);
        let mut e = Edit::plain("m.txt".into(), &src);
        e.insert("X");
        assert_eq!(e.disk_text(), "Xa\nb\nc\r\nd\ne\n");
        // Un salto nuevo es como el de su línea.
        e.place(Pos::new(2, 1), false);
        e.newline();
        assert_eq!(e.disk_text(), "Xa\nb\nc\r\n\r\nd\ne\n");
        e.place(Pos::new(0, 2), false);
        e.newline();
        assert_eq!(e.disk_text(), "Xa\n\nb\nc\r\n\r\nd\ne\n");
        assert!(e.undo() && e.undo());
        // Al juntar dos, queda el de la segunda; al moverse, cada una se lleva el suyo.
        e.place(Pos::new(2, 0), false);
        e.backspace(false);
        assert_eq!(e.disk_text(), "Xa\nbc\r\nd\ne\n");
        e.move_lines(false, false);
        assert_eq!(e.disk_text(), "bc\r\nXa\nd\ne\n");
        e.move_lines(true, true);
        assert_eq!(e.disk_text(), "bc\r\nbc\r\nXa\nd\ne\n");
        e.cut();
        e.toggle_comment("#");
        e.indent(false);
        e.open_line(false);
        while e.undo() {}
        assert!(!e.dirty());
        assert_eq!(e.disk_text(), text);
        while e.redo() {}
        assert_eq!(e.crlf.len(), e.lines.len());
    }

    #[test]
    fn helpers() {
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        use Op::*;
        assert_eq!(diff_lines(&v(&["a", "b", "c"]), &v(&["a", "x", "c"])), vec![Eq, Del, Ins, Eq]);
        assert_eq!(diff_lines(&v(&["a"]), &v(&["x", "a", "y"])), vec![Ins, Eq, Ins]);
        assert_eq!(diff_lines(&v(&["a", "b"]), &v(&["b", "a"])), vec![Del, Eq, Ins]);
        assert_eq!(display_col("\tab", 1), 4);
        assert_eq!(byte_at("\tab", 4.2), 1);
        assert_eq!(byte_at("ab", 0.6), 1);
        assert_eq!(word_left("foo.bar  ", 9), 4);
        assert_eq!(word_right("foo.bar", 3), 4);
        assert_eq!(guess_indent(&v(&["a", "  b", "    c"])), "  ");
        assert_eq!(funcname(&v(&["fn a() {", "  x"])), "fn a() {");
    }
}
