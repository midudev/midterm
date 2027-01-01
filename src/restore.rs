//! Sesión guardada: al salir (⌘Q, o al apagar o cerrar la sesión de macOS) se apunta dónde estaba
//! cada ventana, sus pestañas y paneles y lo que se veía en cada terminal; al volver a abrir
//! midterm sale todo igual. Cerrar la última ventana no guarda nada (solo su sitio en la pantalla):
//! es como en Terminal, cerrar es tirar. Mientras está abierta también se guarda sola cada poco
//! (`save_live`), así que si se cierra de golpe (un cuelgue, macOS que la mata) vuelve casi todo.
//!
//! Lo que había en cada terminal se guarda como texto con sus colores (secuencias ANSI), con las
//! líneas partidas solo donde lo estaban de verdad: al recuperarlo a otro ancho se recoloca igual
//! que al redimensionar. Las marcas de los bloques de comandos (ver `scanner`) van dentro, así que
//! los bloques vuelven con su comando, su duración y si fallaron. Los programas no sobreviven a la
//! salida (las shells reciben SIGHUP), pero una conversación de Claude Code se reanuda: se lanza
//! `claude --resume` con su id en el primer prompt de la shell nueva.
//!
//! Todo va a `~/Library/Application Support/midterm/session/` (`session.toml` y un fichero por
//! terminal), solo legible por el usuario. Solo lo usa la primera midterm abierta: una segunda
//! (`cargo run` desde otra) ni lo recupera ni lo pisa.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use alacritty_terminal::Term;
use serde::{Deserialize, Serialize};

use crate::blocks::row_mark;
use crate::config;
use crate::pane::{BlockInfo, Shared};

const VERSION: u32 = 1;
/// Filas que se guardan, como mucho, de cada terminal (las últimas).
const MAX_LINES: i32 = 50_000;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    /// Cuándo se guardó, en segundos desde 1970.
    pub saved: u64,
    /// La última ventana tenía la barra lateral plegada: la primera se abre así aunque no haya
    /// nada que recuperar (ni se recupere la sesión: `restore_session = false`).
    #[serde(skip_serializing_if = "is_false")]
    pub sidebar_closed: bool,
    /// Dónde estaba la última ventana: la primera se abre ahí aunque no haya nada que recuperar.
    pub last: Option<Frame>,
    /// De la más antigua a la que estaba delante.
    pub windows: Vec<WinState>,
}

impl Session {
    pub fn new() -> Session {
        Session { version: VERSION, saved: now_secs(), ..Default::default() }
    }
}

/// Esquina superior izquierda y tamaño del contenido, en puntos de pantalla.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WinState {
    pub frame: Option<Frame>,
    /// ⌘+ / ⌘- de la ventana.
    pub zoom: f32,
    /// El ancho que se le dio a la barra lateral arrastrando su borde, en puntos (0: el de siempre).
    #[serde(skip_serializing_if = "is_zero")]
    pub sidebar: f32,
    /// La barra lateral estaba plegada.
    #[serde(skip_serializing_if = "is_false")]
    pub sidebar_closed: bool,
    pub active: usize,
    pub tabs: Vec<TabState>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TabState {
    /// Panel con el foco: su posición entre las hojas del árbol, en orden.
    pub focused: usize,
    /// Panel ampliado (⇧⌘↩), contado igual que `focused`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximized: Option<usize>,
    /// Los paneles que flotan, de abajo arriba. Cuentan como hojas detrás de las del árbol.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub floats: Vec<FloatState>,
    /// El árbol de paneles en preorden: cada división va seguida de sus dos lados.
    pub nodes: Vec<NodeState>,
}

/// Un panel flotante (ver `layout::Float`).
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct FloatState {
    pub node: NodeState,
    /// Tamaño y distancia a su esquina, en puntos.
    pub size: [f32; 2],
    pub offset: [f32; 2],
    /// La esquina: derecha y abajo.
    pub right: bool,
    pub bottom: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub pill: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct NodeState {
    /// "split", "term", "agents", "ports", "procs" o "web".
    pub kind: String,
    /// División: paneles lado a lado y lo que se lleva el primero.
    #[serde(skip_serializing_if = "is_false")]
    pub horizontal: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub ratio: f32,
    /// Panel plegado en una pestaña vertical.
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    pub cwd: Option<String>,
    #[cfg(windows)]
    pub profile: Option<String>,
    /// Fichero, dentro de la carpeta de la sesión, con lo que se veía en el terminal.
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockState>,
    /// Conversación de Claude Code que corría en el panel: se reanuda al abrir.
    pub claude: Option<String>,
    /// Navegador: la página que enseñaba.
    pub url: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BlockState {
    pub id: u64,
    pub command: Option<String>,
    /// Ver `BlockInfo::exact`. Las sesiones de antes no lo llevan: sus órdenes de varias líneas se
    /// guardaron en una.
    #[serde(skip_serializing_if = "is_false")]
    pub exact: bool,
    pub exit: Option<i32>,
    pub secs: f32,
    pub started: bool,
}

/// Lo que recibe un terminal nuevo para seguir donde estaba el de antes.
pub struct Restored {
    /// Texto (ANSI) que se pinta antes de arrancar la shell.
    pub screen: Vec<u8>,
    pub blocks: Vec<BlockState>,
    /// Comando que la shell ejecuta en su primer prompt (con la integración de zsh).
    pub run: Option<String>,
    /// Bloque del aviso «Sesión recuperada» que va al final de `screen`.
    pub banner: Option<u64>,
}

/// Pone debajo de `screen` un aviso tenue (`text`, con cuándo es) en un bloque propio, sin
/// comando: si no, contaría como salida del último. Devuelve el id del bloque.
pub fn add_banner(screen: &mut Vec<u8>, blocks: &mut Vec<BlockState>, text: &str) -> u64 {
    let id = blocks.iter().map(|b| b.id).max().unwrap_or(0) + 1;
    blocks.push(BlockState { id, ..Default::default() });
    let mark = crate::scanner::MARK_SCHEME;
    screen.extend_from_slice(
        format!("\x1b]8;id=mt{id};{mark}{id}\x1b\\\x1b[2m{text}\x1b[0m\x1b]8;;\x1b\\\r\n").as_bytes(),
    );
    id
}

fn dir() -> PathBuf {
    config::data_dir().join("session")
}

/// ¿Es esta midterm la que guarda y recupera la sesión? Solo la primera que se abre: se queda
/// con un cerrojo (`flock`) que el sistema suelta al terminar el proceso. Rust abre los ficheros
/// con `O_CLOEXEC`, así que las shells no lo heredan.
pub fn owned() -> bool {
    static LOCK: OnceLock<Option<std::fs::File>> = OnceLock::new();
    LOCK.get_or_init(|| crate::os::profile_lock("session.lock")).is_some()
}

/// Arranques seguidos que pueden acabar de golpe al recuperar la sesión antes de apartarla. Uno solo
/// puede ser un apagón.
const MAX_ATTEMPTS: u32 = 2;

/// Arranques que han empezado a recuperar la sesión y aún no han llegado a `survived`.
fn attempts(base: &Path) -> PathBuf {
    base.join("session.attempts")
}

/// Antes de `load`. Si los últimos arranques se cerraron de golpe nada más recuperar la sesión, lo
/// más probable es que sea por ella: se aparta, sin borrarla, para que este no acabe igual.
/// Devuelve adónde.
pub fn begin() -> std::io::Result<Option<PathBuf>> {
    begin_in(&config::data_dir())
}

fn begin_in(base: &Path) -> std::io::Result<Option<PathBuf>> {
    recover_previous(base)?;
    let cur = base.join("session");
    if !cur.try_exists()? {
        return Ok(None);
    }
    let count = attempts(base);
    let failed: u32 = std::fs::read_to_string(&count).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if failed < MAX_ATTEMPTS {
        // Si no se puede apuntar, se recupera igual.
        let _ = crate::os::write_private_cache(&count, (failed + 1).to_string().as_bytes());
        return Ok(None);
    }
    let aside = base.join(format!("session.failed-{}", local_time(now_secs(), "%Y%m%d-%H%M%S")));
    std::fs::rename(cur, &aside)?;
    let _ = std::fs::remove_file(count);
    Ok(Some(aside))
}

/// El arranque ha ido bien (o se ha salido sin más): la sesión no lo tira.
pub fn survived() {
    let _ = std::fs::remove_file(attempts(&config::data_dir()));
}

/// Solo `Ok(None)` significa que se puede empezar una sesión nueva sin pisar otra.
pub fn load() -> std::io::Result<Option<Session>> {
    load_from(&config::data_dir())
}

fn load_from(base: &Path) -> std::io::Result<Option<Session>> {
    use std::io::{Error, ErrorKind};
    recover_previous(base)?;
    let cur = base.join("session");
    let file = cur.join("session.toml");
    let meta = match cur.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !meta.is_dir() {
        return Err(ErrorKind::InvalidData.into());
    }
    if !file.try_exists()? && std::fs::read_dir(&cur)?.next().is_none() {
        return Ok(None);
    }
    if !file.symlink_metadata()?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    let text = std::fs::read_to_string(file)?;
    // Los errores de TOML incluyen el contenido de la línea. No exponerlo en el aviso ni en el log.
    let s: Session = toml::from_str(&text).map_err(|_| Error::from(ErrorKind::InvalidData))?;
    if s.version != VERSION {
        return Err(ErrorKind::Unsupported.into());
    }
    if s.windows.iter().any(|w| !w.zoom.is_finite() || w.tabs.iter().any(|t| !valid_layout(t))) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Some(s))
}

/// El árbol se guarda plano. Validar sus dos ramas antes de construirlo de forma
/// recursiva evita agotar la pila con una cadena de divisiones en un fichero dañado.
fn valid_layout(tab: &TabState) -> bool {
    let mut pending = vec![0];
    for node in &tab.nodes {
        let Some(depth) = pending.pop() else { return false };
        if node.kind == "split" {
            if depth >= 128 {
                return false;
            }
            pending.extend([depth + 1; 2]);
        }
    }
    pending.is_empty() && tab.floats.iter().all(|f| f.node.kind != "split")
}

/// Lo que se veía en un terminal (`NodeState::screen`).
pub fn read_screen(name: &str) -> Vec<u8> {
    if !name.ends_with(".ans") || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Vec::new();
    }
    let path = dir().join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    std::fs::read(path).unwrap_or_default()
}

/// Si se interrumpió el cambio de carpetas entre los dos renombrados, la última
/// sesión completa está en `session.old`. Nunca la pisamos al arrancar de nuevo.
fn recover_previous(base: &Path) -> std::io::Result<()> {
    let (cur, old) = (base.join("session"), base.join("session.old"));
    if !cur.try_exists()? && old.try_exists()? {
        std::fs::rename(old, cur)?;
    }
    Ok(())
}

fn replace_session(base: &Path) -> std::io::Result<()> {
    recover_previous(base)?;
    let (cur, tmp, old) = (base.join("session"), base.join("session.new"), base.join("session.old"));
    if cur.try_exists()? {
        if old.try_exists()? {
            std::fs::remove_dir_all(&old)?;
        }
        std::fs::rename(&cur, &old)?;
    }
    if let Err(e) = std::fs::rename(tmp, cur) {
        recover_previous(base)?;
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(old);
    Ok(())
}

/// Guarda la sesión y lo que se veía en cada terminal (nombre del fichero y contenido). Se
/// escribe aparte y se cambia de una vez por la anterior: si algo falla a medias, queda la de antes.
pub fn save(session: &Session, screens: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    let base = config::data_dir();
    let tmp = base.join("session.new");
    if tmp.try_exists()? {
        std::fs::remove_dir_all(&tmp)?;
    }
    crate::os::private_dir().create(&tmp)?;
    let write = |name: &str, bytes: &[u8]| -> std::io::Result<()> {
        let mut f = crate::os::private_file().create_new(true).open(tmp.join(name))?;
        f.write_all(bytes)
    };
    for (name, bytes) in screens {
        write(name, bytes)?;
    }
    let text = toml::to_string(session).map_err(std::io::Error::other)?;
    write("session.toml", text.as_bytes())?;
    replace_session(&base)
}

/// Guarda la sesión con midterm abierta, sobre la que hay: escribe los terminales que han cambiado
/// (`fresh`, con nombres que no se han usado), cambia `session.toml` de una vez y luego borra lo
/// que ya no nombra. Si se corta a medias (el cuelgue que esto quiere cubrir), el `session.toml`
/// que queda está entero y sus ficheros, en su sitio.
pub fn save_live(session: &Session, fresh: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    recover_previous(&config::data_dir())?;
    write_live(&dir(), session, fresh)
}

fn write_live(cur: &std::path::Path, session: &Session, fresh: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    crate::os::private_dir().create(cur)?;
    let write = |name: &str, bytes: &[u8]| -> std::io::Result<()> {
        let mut f = crate::os::private_file().create_new(true).open(cur.join(name))?;
        f.write_all(bytes)
    };
    for (name, bytes) in fresh {
        write(name, bytes)?;
    }
    let text = toml::to_string(session).map_err(std::io::Error::other)?;
    let _ = std::fs::remove_file(cur.join("session.toml.new"));
    write("session.toml.new", text.as_bytes())?;
    std::fs::rename(cur.join("session.toml.new"), cur.join("session.toml"))?;
    let used: std::collections::HashSet<&str> = session
        .windows
        .iter()
        .flat_map(|w| &w.tabs)
        .flat_map(|t| t.nodes.iter().chain(t.floats.iter().map(|f| &f.node)))
        .filter_map(|n| n.screen.as_deref())
        .collect();
    for e in std::fs::read_dir(cur)?.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".ans") && !used.contains(&*name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(())
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Conversión común para sesiones, cuotas y estadísticas, con la zona local vigente.
pub fn local_date(secs: u64) -> Option<jiff::ZonedDateTime> {
    let t = jiff::Timestamp::from_second(secs.try_into().ok()?).ok()?;
    Some(t.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

/// La fecha `secs` (segundos desde 1970) en hora local con el formato de `strftime`.
pub fn local_time(secs: u64, format: &str) -> String {
    let Some(t) = local_date(secs) else { return String::new() };
    jiff::fmt::strtime::format(format, &t).unwrap_or_default()
}

// ───────────────────────── Terminal ─────────────────────────

/// Lo que se veía en el terminal y sus bloques, para guardarlo. `resume`: el programa en marcha
/// es una conversación que se va a reanudar y volverá a contarse sola, así que su bloque no se
/// guarda. Tampoco el prompt en que se esperaba: la shell nueva pinta el suyo.
///
/// Si hay un programa a pantalla completa (vim, htop…) se guarda lo de debajo, la pantalla
/// principal: se vuelve a ella, así que solo vale al salir (el panel ya no se dibuja más).
pub fn capture(s: &mut Shared, resume: bool) -> (Vec<u8>, Vec<BlockState>) {
    if s.term.mode().contains(TermMode::ALT_SCREEN) {
        s.term.swap_alt();
    }
    snapshot(s, resume).unwrap_or_default()
}

/// Como `capture`, pero sin tocar el terminal, para guardar con midterm abierta. `None` si hay un
/// programa a pantalla completa: lo de debajo no se puede leer sin quitarlo.
pub fn snapshot(s: &Shared, resume: bool) -> Option<(Vec<u8>, Vec<BlockState>)> {
    if s.term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let cursor = s.term.grid().cursor.point.line.0;
    let skip = match s.blocks.back() {
        Some(b) if s.integration && (s.at_prompt || (resume && b.running())) => Some(b.id),
        _ => None,
    };
    let mut end = match skip {
        // Sin marca porque se borró al empezar (lo lanzó la pantalla de inicio): todo es suyo.
        Some(id) => block_top(&s.term, id, cursor)
            .or_else(|| s.block(id).filter(|b| b.bare).map(|_| s.term.topmost_line().0))
            .unwrap_or(cursor),
        // Con la integración, lo de la fila del cursor es salida (el prompt ya tiene su marca).
        None if s.integration => cursor + 1,
        // Sin ella, la fila del cursor es el prompt.
        None => cursor,
    };
    // Si desde que volvió no ha pasado nada, el aviso de la vez anterior se quita: al recuperar
    // sale otro con la fecha nueva, y así no se amontonan en un panel que no se usa.
    let newest = s.blocks.iter().rev().find(|b| Some(b.id) != skip).map(|b| b.id);
    let banner = s.restored_banner.filter(|b| newest == Some(*b));
    if let Some(top) = banner.and_then(|b| block_top(&s.term, b, end - 1)) {
        end = top;
    }
    let screen = dump(&s.term, end);
    let blocks = s.blocks.iter().filter(|b| Some(b.id) != skip && Some(b.id) != banner).map(block_state).collect();
    Some((screen, blocks))
}

/// Lo que se guarda de un bloque. La orden que empezaba por espacio no va al historial de la
/// shell, así que tampoco a un fichero de midterm.
fn block_state(b: &BlockInfo) -> BlockState {
    let command = b.command.clone().filter(|_| !b.private);
    BlockState {
        id: b.id,
        exact: b.exact && command.is_some(),
        command,
        exit: b.exit,
        secs: b.duration().or_else(|| b.started.map(|s| s.elapsed())).map_or(0.0, |d| d.as_secs_f32()),
        started: b.started.is_some(),
    }
}

/// Primera fila del bloque `id` (la de más arriba con su marca), buscando desde `from` hacia
/// arriba hasta la marca de otro bloque. `None` si no la tiene ninguna.
fn block_top<T>(term: &Term<T>, id: u64, from: i32) -> Option<i32> {
    let top = term.topmost_line().0;
    let mut first = None;
    let mut l = from.min(term.screen_lines() as i32 - 1);
    while l >= top {
        match row_mark(term, Line(l)) {
            Some(m) if m == id => first = Some(l),
            Some(_) => break,
            None => {},
        }
        l -= 1;
    }
    first
}

/// El bloque que vuelve, ya terminado: con la duración que tenía y sin hora (sale del historial
/// de zsh, que la tiene; por eso no se ofrece en el menú de ↑).
pub fn block_info(b: &BlockState, now: Instant) -> BlockInfo {
    // Del fichero puede venir cualquier número, también infinito.
    let ran = Duration::try_from_secs_f32(b.secs).unwrap_or_default();
    let started = b.started.then(|| now.checked_sub(ran).unwrap_or(now));
    BlockInfo {
        id: b.id,
        command: b.command.clone(),
        exact: b.exact,
        started,
        finished: started.map(|_| now),
        exit: b.exit,
        private: false,
        restored: true,
        bare: false,
    }
}

/// Atributos de una celda que se escriben con SGR.
#[derive(Clone, Copy, PartialEq)]
struct Pen {
    fg: Color,
    bg: Color,
    underline: Option<Color>,
    flags: Flags,
}

const PEN_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

impl Pen {
    const PLAIN: Pen = Pen {
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        underline: None,
        flags: Flags::empty(),
    };

    fn of(cell: &Cell) -> Pen {
        Pen { fg: cell.fg, bg: cell.bg, underline: cell.underline_color(), flags: cell.flags & PEN_FLAGS }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b[0");
        let f = self.flags;
        for (flag, code) in [
            (Flags::BOLD, ";1"),
            (Flags::DIM, ";2"),
            (Flags::ITALIC, ";3"),
            (Flags::UNDERLINE, ";4"),
            (Flags::DOUBLE_UNDERLINE, ";4:2"),
            (Flags::UNDERCURL, ";4:3"),
            (Flags::DOTTED_UNDERLINE, ";4:4"),
            (Flags::DASHED_UNDERLINE, ";4:5"),
            (Flags::INVERSE, ";7"),
            (Flags::HIDDEN, ";8"),
            (Flags::STRIKEOUT, ";9"),
        ] {
            if f.contains(flag) {
                out.extend_from_slice(code.as_bytes());
            }
        }
        sgr_color(out, 38, self.fg);
        sgr_color(out, 48, self.bg);
        if let Some(c) = self.underline {
            sgr_color(out, 58, c);
        }
        out.push(b'm');
    }
}

/// `base`: 38 (texto), 48 (fondo) o 58 (subrayado). Los colores por defecto no se escriben.
fn sgr_color(out: &mut Vec<u8>, base: u8, c: Color) {
    use std::io::Write;
    match c {
        Color::Spec(rgb) => {
            let _ = write!(out, ";{base};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        },
        Color::Indexed(i) => {
            let _ = write!(out, ";{base};5;{i}");
        },
        Color::Named(n) => {
            let n = n as usize;
            let dim = NamedColor::DimBlack as usize;
            let i = match n {
                0..=15 => n,
                _ if (dim..dim + 8).contains(&n) => n - dim,
                _ => return,
            };
            let _ = match base {
                38 if i < 8 => write!(out, ";{}", 30 + i),
                38 => write!(out, ";{}", 90 + i - 8),
                48 if i < 8 => write!(out, ";{}", 40 + i),
                48 => write!(out, ";{}", 100 + i - 8),
                _ => write!(out, ";{base};5;{i}"),
            };
        },
    }
}

/// ¿Se ve algo en la celda? Un espacio con fondo, subrayado o una marca de bloque (el prompt
/// propio marca filas en blanco) también cuenta.
fn visible(cell: &Cell) -> bool {
    cell.c != ' '
        || cell.bg != Color::Named(NamedColor::Background)
        || cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        || cell.extra.is_some()
}

/// Lo que pueden ocupar los enlaces de un volcado. La dirección se escribe cada vez que cambia el
/// enlace: unos pocos bytes por celda la repetirían hasta llenar la memoria. Los demás se quedan
/// en texto.
const LINKS_MAX: usize = 4 * 1024 * 1024;

fn write_link(out: &mut Vec<u8>, link: Option<&Hyperlink>) {
    use std::io::Write;
    match link {
        Some(l) => {
            let _ = write!(out, "\x1b]8;id={};{}\x1b\\", l.id(), l.uri());
        },
        None => out.extend_from_slice(b"\x1b]8;;\x1b\\"),
    }
}

/// El historial y la pantalla del terminal hasta la fila `end` (sin incluirla) como texto con
/// sus atributos. Las filas partidas por el ajuste de línea van seguidas (al pintarlas a otro
/// ancho se recolocan solas); el resto acaba en `\r\n`. Sin filas en blanco al principio ni al
/// final, y termina con el cursor al principio de una fila nueva.
pub fn dump<T: EventListener>(term: &Term<T>, end: i32) -> Vec<u8> {
    let grid = term.grid();
    let cols = grid.columns();
    let end = end.min(grid.screen_lines() as i32);
    let top = grid.topmost_line().0.max(end - MAX_LINES);
    let mut out = Vec::new();
    let mut pen = Pen::PLAIN;
    let mut link: Option<Hyperlink> = None;
    let mut link_bytes = 0usize;
    // Saltos de línea pendientes: solo se escriben si después viene algo.
    let mut newlines = 0usize;
    let mut started = false;
    for l in top..end {
        let row = &grid[Line(l)];
        let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let last =
            if wrapped { cols } else { (0..cols).rev().find(|&c| visible(&row[Column(c)])).map_or(0, |c| c + 1) };
        if last > 0 {
            if started {
                for _ in 0..newlines {
                    out.extend_from_slice(b"\r\n");
                }
            }
            newlines = 0;
            started = true;
        }
        for c in 0..last {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let p = Pen::of(cell);
            if p != pen {
                p.write(&mut out);
                pen = p;
            }
            let h = cell.hyperlink().filter(|_| link_bytes < LINKS_MAX);
            if h != link {
                let from = out.len();
                write_link(&mut out, h.as_ref());
                link_bytes += out.len() - from;
                link = h;
            }
            // Un tabulador se queda en la celda donde empezó (para copiarlo), pero cada celda es
            // una columna: escrito tal cual, saltaría a la siguiente parada y movería lo de detrás.
            let ch = if cell.c < ' ' { ' ' } else { cell.c };
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            for z in cell.zerowidth().unwrap_or(&[]).iter().take(crate::guard::MAX_ZEROWIDTH) {
                out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
            }
        }
        if wrapped {
            continue;
        }
        // Fin de línea: nada se arrastra a la siguiente (ni el fondo, al desplazarse).
        if link.take().is_some() {
            write_link(&mut out, None);
        }
        if pen != Pen::PLAIN {
            out.extend_from_slice(b"\x1b[0m");
            pen = Pen::PLAIN;
        }
        newlines += 1;
    }
    if link.is_some() {
        write_link(&mut out, None);
    }
    if pen != Pen::PLAIN {
        out.extend_from_slice(b"\x1b[0m");
    }
    if started {
        out.extend_from_slice(b"\r\n");
    }
    out
}

// ───────────────────────── Claude Code ─────────────────────────

/// Carpetas de Claude Code: la de `CLAUDE_CONFIG_DIR`, si la hay, y `~/.claude`.
pub(crate) fn claude_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(config::home_dir().join(".claude"));
    dirs
}

/// La conversación de Claude Code que lleva alguno de estos procesos (los del primer plano del
/// panel). Claude Code apunta la suya en `~/.claude/sessions/<pid>.json` mientras corre.
pub fn claude_session(pids: &[i32]) -> Option<String> {
    let dirs = claude_dirs();
    pids.iter().find_map(|pid| {
        dirs.iter().find_map(|d| {
            let text = std::fs::read_to_string(d.join("sessions").join(format!("{pid}.json"))).ok()?;
            json_str(&text, "sessionId").filter(|id| valid_id(id)).map(str::to_string)
        })
    })
}

/// El valor de texto de `key` en un JSON plano (sin escapes: un id no los lleva).
pub(crate) fn json_str<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

/// El id va a un comando de la shell: solo letras, números y guiones.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Dims;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config as TermConfig;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term(cols: usize, rows: usize, input: &[u8]) -> Term<VoidListener> {
        let cfg = TermConfig { scrolling_history: 1000, ..Default::default() };
        let mut t = Term::new(cfg, &Dims { cols, rows }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, input);
        t
    }

    fn text<T>(t: &Term<T>) -> Vec<String> {
        let g = t.grid();
        (g.topmost_line().0..g.screen_lines() as i32)
            .map(|l| {
                let row = &g[Line(l)];
                // Un tabulador vuelve como espacio (ver `dump`).
                let ch = |c: usize| if row[Column(c)].c == '\t' { ' ' } else { row[Column(c)].c };
                (0..g.columns()).map(ch).collect::<String>().trim_end().to_string()
            })
            .collect()
    }

    /// El enlace se pone una vez y el cursor salta una celda sí y otra no: cuatro bytes por cada
    /// dirección que se escribe.
    #[test]
    fn links_cannot_blow_up_the_dump() {
        let row = "x\x1b[C".repeat(50);
        let input = format!("\x1b]8;;http://{}\x1b\\{}", "a".repeat(2000), format!("{row}\r\n").repeat(200));
        let t = term(100, 6, input.as_bytes());
        let out = dump(&t, 6);
        assert!(out.len() < LINKS_MAX + 100_000, "{}", out.len());
        // El texto está entero y el último enlace, cerrado.
        let back = term(100, 6, &out);
        assert_eq!(text(&t).concat().matches('x').count(), text(&back).concat().matches('x').count());
        assert!(back.grid().cursor.template.hyperlink().is_none());
    }

    #[test]
    fn dump_round_trips_text_colors_and_links() {
        let input = b"\x1b[1;31mred\x1b[0m plain\r\n\r\n\x1b[48;5;22m bg \x1b[0m\r\n\x1b]8;;https://x.dev\x1b\\link\x1b]8;;\x1b\\ \xe4\xbd\xa0\xe5\xa5\xbd\r\n";
        let a = term(20, 6, input);
        let cursor = a.grid().cursor.point.line.0;
        let saved = dump(&a, cursor);
        let b = term(20, 6, &saved);
        assert_eq!(text(&a), text(&b));
        assert_eq!(b.grid().cursor.point.line.0, cursor);
        let (ra, rb) = (&a.grid()[Line(0)][Column(0)], &b.grid()[Line(0)][Column(0)]);
        assert_eq!((ra.fg, ra.flags), (rb.fg, rb.flags));
        assert_eq!(a.grid()[Line(2)][Column(1)].bg, b.grid()[Line(2)][Column(1)].bg);
        let link = b.grid()[Line(3)][Column(0)].hyperlink().map(|h| h.uri().to_string());
        assert_eq!(link.as_deref(), Some("https://x.dev"));
    }

    #[test]
    fn tabs_keep_the_columns() {
        let a = term(40, 4, b"bin\t\tlibexec\tx\r\n");
        let saved = dump(&a, a.grid().cursor.point.line.0);
        assert!(!saved.contains(&b'\t'));
        assert_eq!(text(&term(40, 4, &saved)), text(&a));
    }

    #[test]
    fn wrapped_lines_reflow_to_the_new_width() {
        let a = term(10, 4, b"abcdefghijklmno\r\nxyz\r\n");
        let saved = dump(&a, a.grid().cursor.point.line.0);
        assert_eq!(saved, b"abcdefghijklmno\r\nxyz\r\n");
        let b = term(20, 4, &saved);
        assert_eq!(&text(&b)[..2], ["abcdefghijklmno", "xyz"]);
    }

    #[test]
    fn drops_blank_rows_at_the_edges() {
        let a = term(10, 6, b"\r\n\r\nhola\r\n\r\n\r\n");
        assert_eq!(dump(&a, 6), b"hola\r\n");
        assert_eq!(dump(&term(10, 4, b""), 4), b"");
    }

    #[test]
    fn restored_blocks_keep_their_duration_and_stay_out_of_history() {
        let b = BlockState { id: 7, command: Some("ls".into()), exact: true, exit: Some(1), secs: 2.0, started: true };
        let info = block_info(&b, Instant::now());
        assert_eq!(info.duration().map(|d| d.as_secs()), Some(2));
        assert!(info.restored && info.exact && !info.running());
        // Al volver a guardarlo no pierde la orden; una que empezaba por espacio no se guarda.
        assert_eq!(block_state(&info), b);
        let private = block_state(&BlockInfo { private: true, ..info });
        assert_eq!(private, BlockState { command: None, exact: false, ..b });
        // Una sesión guardada antes de que las órdenes llegaran tal cual.
        let old: BlockState = toml::from_str("id = 7\ncommand = \"rm -rf a b\"\nsecs = 1.0\nstarted = true").unwrap();
        assert!(!block_info(&old, Instant::now()).exact);
        assert_eq!(info.exit, Some(1));
    }

    #[test]
    fn a_damaged_duration_cannot_crash_the_restore() {
        let now = Instant::now();
        for secs in ["inf", "-inf", "nan", "-1.0", "1e38"] {
            let b: BlockState = toml::from_str(&format!("id = 1\nstarted = true\nsecs = {secs}")).unwrap();
            assert_eq!(block_info(&b, now).duration(), Some(Duration::ZERO), "{secs}");
        }
    }

    #[test]
    fn a_session_that_crashes_every_start_is_set_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        // Sin sesión no hay nada que contar.
        assert!(begin_in(base).unwrap().is_none() && !attempts(base).exists());
        std::fs::create_dir(base.join("session")).unwrap();
        std::fs::write(base.join("session/session.toml"), "version = 1").unwrap();
        // Un cierre de golpe suelto no la pierde, ni dos que no son seguidos.
        for _ in 0..3 {
            assert!(begin_in(base).unwrap().is_none());
            assert!(begin_in(base).unwrap().is_none());
            std::fs::remove_file(attempts(base)).unwrap();
        }
        for _ in 0..MAX_ATTEMPTS {
            assert!(begin_in(base).unwrap().is_none());
            assert!(load_from(base).unwrap().is_some());
        }
        let aside = begin_in(base).unwrap().unwrap();
        assert_eq!(std::fs::read(aside.join("session.toml")).unwrap(), b"version = 1");
        assert!(load_from(base).unwrap().is_none());
        // La siguiente empieza de cero.
        assert!(begin_in(base).unwrap().is_none() && !attempts(base).exists());
    }

    #[test]
    fn reads_the_claude_session_id() {
        let json = r#"{"pid":77291,"sessionId":"d8fa8fa6-c2aa-408d-beb5-71637c3c78fb","cwd":"/x"}"#;
        assert_eq!(json_str(json, "sessionId"), Some("d8fa8fa6-c2aa-408d-beb5-71637c3c78fb"));
        assert_eq!(json_str(r#"{"sessionId" : "a b"}"#, "sessionId"), Some("a b"));
        assert!(!valid_id("a b") && !valid_id("$(rm)") && valid_id("d8fa8fa6-c2aa"));
    }

    #[test]
    fn local_times_reject_out_of_range_sessions_and_invalid_formats() {
        assert!(local_date(u64::MAX).is_none());
        assert_eq!(local_time(u64::MAX, "%Y"), "");
        assert_eq!(local_time(1_800_000_000, "%"), "");
        assert_eq!(local_time(1_800_000_000, "%Y-%m-%d %H:%M").len(), 16);
        assert_eq!(local_time(1_800_000_000, "%b %d · %H:%M").chars().count(), 14);
    }

    #[test]
    fn no_session_is_distinct_from_a_broken_or_newer_session() {
        let base = tempfile::tempdir().unwrap();
        let load = || load_from(base.path());
        assert!(load().unwrap().is_none());
        let dir = base.path().join("session");
        std::fs::create_dir(&dir).unwrap();
        assert!(load().unwrap().is_none());
        std::fs::write(dir.join("0.ans"), b"keep").unwrap();
        assert!(load().is_err());
        let path = dir.join("session.toml");
        for invalid in ["version =", "version = 999", "version = 1\n[[windows]]\nzoom = nan"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(load().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
            assert_eq!(std::fs::read(dir.join("0.ans")).unwrap(), b"keep");
        }
        std::fs::write(&path, "version = 1\nsidebar_closed = true").unwrap();
        assert!(load().unwrap().unwrap().sidebar_closed);
    }

    #[test]
    fn a_damaged_flat_layout_cannot_recurse_without_limit() {
        let split = || NodeState { kind: "split".into(), ..Default::default() };
        let term = || NodeState { kind: "term".into(), ..Default::default() };
        let mut t = TabState { nodes: vec![split(), term()], ..Default::default() };
        assert!(!valid_layout(&t));
        t.nodes.push(term());
        assert!(valid_layout(&t));
        t.nodes.push(term());
        assert!(!valid_layout(&t));
        t.nodes = (0..256).map(|_| split()).chain((0..257).map(|_| term())).collect();
        assert!(!valid_layout(&t));
    }

    #[test]
    fn interrupted_session_swap_recovers_before_loading_or_saving_again() {
        let base = tempfile::tempdir().unwrap();
        let cur = base.path().join("session");
        let old = base.path().join("session.old");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("screen.ans"), b"previous").unwrap();
        recover_previous(base.path()).unwrap();
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"previous");

        // Si el segundo renombrado falla, la sesión sigue disponible inmediatamente.
        assert!(replace_session(base.path()).is_err());
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"previous");
        let tmp = base.path().join("session.new");
        std::fs::create_dir(&tmp).unwrap();
        std::fs::write(tmp.join("screen.ans"), b"next").unwrap();
        replace_session(base.path()).unwrap();
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"next");
        assert!(!old.exists());
    }

    #[test]
    fn live_save_keeps_only_what_the_session_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let node = |screen: &str| NodeState { kind: "term".into(), screen: Some(screen.into()), ..Default::default() };
        let tab = |nodes| TabState { focused: 0, maximized: None, floats: Vec::new(), nodes };
        let mut s = Session::new();
        s.windows =
            vec![WinState { tabs: vec![tab(vec![node("1-1.ans")]), tab(vec![node("1-2.ans")])], ..Default::default() }];
        s.windows[0].tabs[0].floats.push(FloatState { node: node("1-4.ans"), ..Default::default() });
        let fresh = [("1-1.ans", b'a'), ("1-2.ans", b'b'), ("1-4.ans", b'd')].map(|(name, c)| (name.into(), vec![c]));
        write_live(&dir, &s, &fresh).unwrap();
        // La segunda vez: un terminal ha cambiado (fichero nuevo), el otro sigue igual y se ha
        // cerrado una pestaña que no tenía nada.
        s.windows[0].tabs[1] = tab(vec![node("1-3.ans")]);
        write_live(&dir, &s, &[("1-3.ans".into(), b"c".to_vec())]).unwrap();
        let mut names: Vec<_> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        crate::sort::ascending(&mut names);
        assert_eq!(names, ["1-1.ans", "1-3.ans", "1-4.ans", "session.toml"]);
        assert_eq!(std::fs::read(dir.join("1-4.ans")).unwrap(), b"d");
        let back: Session = toml::from_str(&std::fs::read_to_string(dir.join("session.toml")).unwrap()).unwrap();
        assert_eq!(back.windows[0].tabs[1].nodes[0].screen.as_deref(), Some("1-3.ans"));
        // Un nombre ya usado no pisa lo que hay: falla y el session.toml de antes sigue entero.
        assert!(write_live(&dir, &s, &[("1-1.ans".into(), b"x".to_vec())]).is_err());
        assert_eq!(std::fs::read(dir.join("1-1.ans")).unwrap(), b"a");
        s.windows[0].tabs[0].floats.clear();
        write_live(&dir, &s, &[]).unwrap();
        assert!(!dir.join("1-4.ans").exists());
    }

    #[test]
    fn session_file_round_trips() {
        let node = NodeState { kind: "term".into(), cwd: Some("/tmp".into()), ..Default::default() };
        let s = Session {
            version: VERSION,
            saved: 1,
            sidebar_closed: true,
            last: Some(Frame { x: 1.0, y: 2.0, w: 3.0, h: 4.0, fullscreen: false }),
            windows: vec![WinState {
                frame: None,
                zoom: 0.0,
                sidebar: 300.0,
                sidebar_closed: true,
                active: 0,
                tabs: vec![TabState {
                    focused: 1,
                    maximized: Some(0),
                    floats: vec![FloatState {
                        node: NodeState { kind: "ports".into(), ..Default::default() },
                        size: [480.0, 300.0],
                        offset: [14.0, 20.0],
                        right: true,
                        pinned: true,
                        ..Default::default()
                    }],
                    nodes: vec![
                        NodeState { kind: "split".into(), horizontal: true, ratio: 0.5, ..Default::default() },
                        node,
                        NodeState { kind: "agents".into(), ..Default::default() },
                    ],
                }],
            }],
        };
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back.last, s.last);
        assert_eq!(back.windows[0].tabs[0].nodes, s.windows[0].tabs[0].nodes);
        assert!(back.sidebar_closed && back.windows[0].sidebar_closed);
        // Las sesiones de antes no lo dicen: la barra, abierta.
        let old: Session = toml::from_str("version = 1\n[[windows]]\nzoom = 0.0\n").unwrap();
        assert!(!old.sidebar_closed && !old.windows[0].sidebar_closed);
    }
}
