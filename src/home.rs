//! Pantalla de inicio: lo primero que se ve al abrir midterm. En vez del prompt de la shell, una
//! caja para pedirle algo a un agente (Claude Code, Codex, Grok…) en la carpeta del proyecto.
//! Al enviarlo, el panel pasa a ser el terminal con el agente en marcha; «o abre una terminal»
//! enseña la shell que ya esperaba debajo.
//!
//! Como los paneles inteligentes, este módulo es solo la vista y la edición del texto: lo que
//! hay que hacer vuelve como `Intent` y lo hace la App (`app/homeglue.rs`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::event::{KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::agents::Agent;
use crate::config::{self, Color};
use crate::draw::Ctx;
use crate::font::{self, Fonts};
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::models::{self, ModelOption};
use crate::renderer::{L_CURSOR, L_TERM, L_TOP};
use crate::voice::Phase as VoicePhase;

/// Cómo recibe cada agente el primer mensaje de una sesión interactiva.
#[derive(Clone, Copy)]
enum PromptArg {
    /// `claude 'mensaje'`
    Positional,
    /// `gemini -i 'mensaje'`
    Flag(&'static str),
}

/// Cómo recibe cada agente el modelo elegido en modo interactivo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelFlag {
    /// El CLI no acepta `--model` en modo interactivo.
    None,
    /// `--model 'id'`
    Space(&'static str),
    /// `--model='id'`
    Equals(&'static str),
}

/// Cómo se abre cada agente (comprobado con el `--help` de cada uno).
struct Launcher {
    agent: Agent,
    bin: &'static str,
    prompt: PromptArg,
    /// Opción para que actúe sin pedir permiso.
    full: &'static str,
    /// Opción para elegir el modelo, si el modo interactivo la admite.
    model: ModelFlag,
}

const LAUNCHERS: &[Launcher] = &[
    Launcher {
        agent: Agent::Claude,
        bin: "claude",
        prompt: PromptArg::Positional,
        full: "--dangerously-skip-permissions",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::Codex,
        bin: "codex",
        prompt: PromptArg::Positional,
        full: "--dangerously-bypass-approvals-and-sandbox",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::Gemini,
        bin: "gemini",
        prompt: PromptArg::Flag("-i"),
        full: "--yolo",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::Grok,
        bin: "grok",
        prompt: PromptArg::Positional,
        full: "--always-approve",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::Antigravity,
        bin: "agy",
        prompt: PromptArg::Flag("-i"),
        full: "--dangerously-skip-permissions",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::Copilot,
        bin: "copilot",
        prompt: PromptArg::Flag("-i"),
        full: "--allow-all",
        model: ModelFlag::Space("--model"),
    },
    Launcher {
        agent: Agent::OpenCode,
        bin: "opencode",
        prompt: PromptArg::Flag("--prompt"),
        full: "--auto",
        model: ModelFlag::None,
    },
    Launcher {
        agent: Agent::Junie,
        bin: "junie",
        prompt: PromptArg::Flag("--prompt"),
        full: "--brave",
        model: ModelFlag::Equals("--model"),
    },
];

impl Launcher {
    /// La orden para la shell: el agente, sus opciones y el mensaje (si hay).
    fn command(&self, prompt: &str, full: bool, model: Option<&str>, shell: &str) -> String {
        #[cfg(windows)]
        let through_ps = shell == "cmd"
            && [prompt, model.unwrap_or("")].iter().any(|s| crate::pane::windows::argument("cmd", s).is_none());
        #[cfg(windows)]
        let quote_arg = |s: &str| {
            if through_ps {
                crate::pane::windows::powershell_literal(s)
            } else if matches!(shell, "pwsh" | "powershell" | "cmd") {
                crate::pane::windows::argument(shell, s).expect("validated shell argument")
            } else {
                quote(s, shell)
            }
        };
        #[cfg(unix)]
        let quote_arg = |s: &str| quote(s, shell);
        let mut cmd = self.bin.to_string();
        if full {
            cmd.push(' ');
            cmd.push_str(self.full);
        }
        if let Some(m) = model.filter(|m| !m.is_empty()) {
            match self.model {
                ModelFlag::None => {},
                ModelFlag::Space(f) => {
                    cmd.push(' ');
                    cmd.push_str(f);
                    cmd.push(' ');
                    cmd.push_str(&quote_arg(m));
                },
                ModelFlag::Equals(f) => {
                    cmd.push(' ');
                    cmd.push_str(f);
                    cmd.push('=');
                    cmd.push_str(&quote_arg(m));
                },
            }
        }
        if !prompt.is_empty() {
            if let PromptArg::Flag(f) = self.prompt {
                cmd.push(' ');
                cmd.push_str(f);
            }
            cmd.push(' ');
            cmd.push_str(&quote_arg(prompt));
        }
        // CMD expande % e ! incluso dentro de comillas. Al necesitar expresiones
        // para datos multilínea, los únicos tokens variables son cadenas Base64.
        #[cfg(windows)]
        if through_ps {
            let ps = platform::system32().join(r"WindowsPowerShell\v1.0\powershell.exe");
            return format!("\"{}\" -NoLogo -NoProfile -Command \"{cmd}\"", ps.display());
        }
        cmd
    }
}

/// El mensaje como un solo argumento de la shell. Con saltos de línea (o tabuladores) va como
/// `$'…'`: así la orden entera es una sola línea y la shell no se queda esperando el resto. fish no
/// lo tiene: ahí `\n` y `\t` van fuera de las comillas.
fn quote(s: &str, shell: &str) -> String {
    if !s.chars().any(|c| c.is_control()) {
        crate::input::quoted(s)
    } else if shell == "fish" {
        let text: String = s.chars().filter(|c| matches!(c, '\n' | '\t') || !c.is_control()).collect();
        crate::input::quoted(&text).replace('\n', r"'\n'").replace('\t', r"'\t'")
    } else {
        let mut out = String::from("$'");
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => {},
                c => out.push(c),
            }
        }
        out.push('\'');
        out
    }
}

/// Carpetas donde suelen estar los agentes. La app abierta desde el Dock no tiene el `PATH` de
/// la shell, así que además del suyo se miran las de los instaladores habituales.
pub(crate) fn bin_dirs() -> Vec<PathBuf> {
    let home = config::home_dir();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect())
        .unwrap_or_default();
    for d in [
        ".local/bin",
        ".bun/bin",
        ".npm-global/bin",
        ".volta/bin",
        ".cargo/bin",
        ".grok/bin",
        ".opencode/bin",
        ".kimi-code/bin",
        "Library/pnpm",
    ] {
        dirs.push(home.join(d));
    }
    #[cfg(windows)]
    {
        dirs.push(home.join("AppData/Roaming/npm"));
        dirs.push(home.join("AppData/Local/pnpm"));
        dirs.push(home.join("AppData/Local/Microsoft/WinGet/Links"));
    }
    #[cfg(unix)]
    {
        dirs.push("/opt/homebrew/bin".into());
        dirs.push("/usr/local/bin".into());
    }
    if let Ok(rd) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        dirs.extend(rd.flatten().map(|e| e.path().join("bin")));
    }
    // La versión por defecto de fnm, en su carpeta según la configuración (`FNM_DIR`, XDG o la
    // de macOS).
    let fnm = std::env::var_os("FNM_DIR").map(PathBuf::from);
    for d in
        fnm.into_iter().chain([".local/share/fnm", "Library/Application Support/fnm", ".fnm"].map(|d| home.join(d)))
    {
        dirs.push(d.join("aliases/default/bin"));
    }
    dirs
}

/// PATH para ejecutar los agentes desde la interfaz, también al abrir desde el Dock.
pub(crate) fn agent_path(dirs: &[PathBuf]) -> std::ffi::OsString {
    let paths = dirs.iter().map(PathBuf::as_path);
    #[cfg(unix)]
    let paths = paths.chain(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(Path::new));
    std::env::join_paths(paths).unwrap_or_default()
}

pub(crate) fn find_bin(dirs: &[PathBuf], bin: &str) -> Option<PathBuf> {
    dirs.iter().filter(|d| d.is_absolute()).find_map(|dir| {
        #[cfg(windows)]
        return ["exe", "cmd", "bat"].iter().map(|ext| dir.join(format!("{bin}.{ext}"))).find(|p| p.is_file());
        #[cfg(unix)]
        {
            let p = dir.join(bin);
            is_exec(&p).then_some(p)
        }
    })
}

#[cfg(unix)]
pub(crate) fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Lee un fichero pequeño y regular sin bloquear el hilo de interfaz (ni FIFOs ni /dev/zero).
fn read_small_regular(path: &Path) -> Option<String> {
    use std::io::Read;
    const LIMIT: u64 = 4096;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(LIMIT as usize));
    file.take(LIMIT + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > LIMIT {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// La rama de git de la carpeta (o el commit, abreviado, si no hay rama), leyendo `.git/HEAD`:
/// sin lanzar git, que la pantalla se dibuja ya.
fn git_branch(dir: &Path) -> Option<String> {
    for p in dir.ancestors() {
        let git = p.join(".git");
        let head = if git.is_dir() {
            git.join("HEAD")
        } else if git.is_file() {
            // Un worktree: `.git` es un fichero que dice dónde está su carpeta de git.
            let s = read_small_regular(&git)?;
            let gd = PathBuf::from(s.trim().strip_prefix("gitdir:")?.trim());
            if gd.is_absolute() { gd } else { p.join(gd) }.join("HEAD")
        } else {
            continue;
        };
        let h = read_small_regular(&head)?;
        let h = h.trim();
        return Some(match h.strip_prefix("ref: ") {
            Some(r) => r.strip_prefix("refs/heads/").unwrap_or(r).to_string(),
            None => h.chars().take(7).collect(),
        });
    }
    None
}

/// Lo que se recuerda entre sesiones: el agente elegido y si actúa sin pedir permiso.
fn prefs_path() -> PathBuf {
    config::data_dir().join("home")
}

/// Lo que enseña el selector de modelos de `agent`: los `models::MENU_MAX` más importantes de
/// `list` y, aunque no lo sea, el que ya se eligió (para que siga con su nombre y su marca).
/// Antigravity, no: su lista ya llega recortada a Gemini 4 y se enseñan todos sus esfuerzos.
fn menu_models(agent: Agent, list: &[ModelOption], selected: &HashMap<String, String>) -> Vec<ModelOption> {
    if agent == Agent::Antigravity {
        return list.to_vec();
    }
    let chosen = LAUNCHERS.iter().filter(|l| l.agent == agent).filter_map(|l| selected.get(l.bin)).map(String::as_str);
    models::top(list, &chosen.collect::<Vec<_>>())
}

fn load_prefs() -> (Option<String>, bool, HashMap<String, String>) {
    let s = std::fs::read_to_string(prefs_path()).unwrap_or_default();
    let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim);
    let mut models = HashMap::new();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("model.") {
            if let Some((bin, id)) = rest.split_once('=') {
                let (bin, id) = (bin.trim(), id.trim());
                if !bin.is_empty() && !id.is_empty() {
                    models.insert(bin.to_string(), id.to_string());
                }
            }
        }
    }
    (get("agent").map(str::to_string), get("full") == Some("1"), models)
}

/// Carpetas recientes que se recuerdan.
const RECENT_MAX: usize = 10;

/// Las carpetas en las que se ha trabajado, la última primero: una ruta por línea.
fn recent_path() -> PathBuf {
    config::data_dir().join("recent")
}

fn parse_recent(s: &str) -> Vec<PathBuf> {
    s.lines().map(PathBuf::from).filter(|p| p.is_absolute()).collect()
}

/// `dir` pasa a ser la más reciente (sin repetirla y sin pasar de `RECENT_MAX`).
fn push_recent(list: &mut Vec<PathBuf>, dir: &Path) {
    list.retain(|p| p != dir);
    list.insert(0, dir.to_path_buf());
    list.truncate(RECENT_MAX);
}

/// Las carpetas recientes, la última primero. Puede que alguna ya no exista.
pub fn recent_folders() -> Vec<PathBuf> {
    parse_recent(&std::fs::read_to_string(recent_path()).unwrap_or_default())
}

/// Se ha trabajado en `dir`: sube al principio de las recientes. La home no se guarda: el menú
/// la ofrece siempre, al final.
pub fn remember_folder(dir: &Path) {
    if !dir.is_absolute() || dir == config::home_dir() || dir.to_str().is_none_or(|s| s.contains('\n')) {
        return;
    }
    let mut list = parse_recent(&std::fs::read_to_string(recent_path()).unwrap_or_default());
    push_recent(&mut list, dir);
    let body: String = list.iter().map(|p| format!("{}\n", p.display())).collect();
    let _ = crate::os::write_private_cache(&recent_path(), body.as_bytes());
}

/// Si el texto lleva un salto de línea o no cabe en una línea, ¿por dónde se parte? Devuelve el
/// principio y el fin (sin el salto) de cada línea. Se parte por el último espacio que quepa; una
/// palabra más larga que la línea, por donde llegue.
pub fn wrap(fonts: &Fonts, s: &str, width: f32, style: u8) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut para = 0;
    loop {
        let end = s[para..].find('\n').map_or(s.len(), |i| para + i);
        let mut start = para;
        let mut x = 0.0;
        let mut space = None;
        for (i, c) in s[para..end].char_indices() {
            let i = para + i;
            let w = fonts.advance(c, style);
            if x + w > width && i > start && c != ' ' {
                let br = space.filter(|&b| b > start).unwrap_or(i);
                out.push((start, br));
                start = br;
                x = s[start..i].chars().map(|c| fonts.advance(c, style)).sum();
                space = None;
            }
            x += w;
            if c == ' ' {
                space = Some(i + 1);
            }
        }
        out.push((start, end));
        if end >= s.len() {
            return out;
        }
        para = end + 1;
    }
}

/// Línea (de `wrap`) en la que está la posición `i`: al partir por un espacio, la posición del
/// corte es el principio de la siguiente.
fn line_of(lines: &[(usize, usize)], i: usize) -> usize {
    lines.iter().rposition(|&(s, _)| s <= i).unwrap_or(0)
}

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn word_left(s: &str, mut i: usize) -> usize {
    while i > 0 && s[..i].chars().next_back().is_some_and(char::is_whitespace) {
        i = prev_char(s, i);
    }
    while i > 0 && s[..i].chars().next_back().is_some_and(|c| !c.is_whitespace()) {
        i = prev_char(s, i);
    }
    i
}

fn word_right(s: &str, mut i: usize) -> usize {
    while i < s.len() && s[i..].chars().next().is_some_and(char::is_whitespace) {
        i = next_char(s, i);
    }
    while i < s.len() && s[i..].chars().next().is_some_and(|c| !c.is_whitespace()) {
        i = next_char(s, i);
    }
    i
}

/// Lo que la App tiene que hacer tras un evento de la pantalla.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    /// Abrir el agente: la orden para la shell, en la carpeta de la pantalla.
    Launch,
    /// Quitar la pantalla y dejar la shell que hay debajo.
    Terminal,
    /// Elegir ficheros: sus rutas se añaden al mensaje (`add_paths`).
    Attach,
    /// Empezar a dictar por voz o, si ya se está dictando, parar (`voice_begin`…).
    Dictate,
    /// Ha abierto el menú de carpetas: hay que darle las recientes y las de los paneles abiertos
    /// (`set_projects`).
    FolderMenu,
    /// Hay que refrescar los modelos del agente en segundo plano (si usa subcomando CLI).
    LoadModels(Agent),
    /// Elegir otra carpeta en el diálogo de macOS.
    ChooseFolder,
    /// Trabajar en otra carpeta: la shell de debajo se abre de nuevo allí (`set_cwd`).
    Cd(PathBuf),
    Copy(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Terminal,
    Input,
    Attach,
    Mic,
    Agent,
    Model,
    /// El logo del agente, que hace de prompt: también abre el menú de agentes.
    Logo,
    Send,
    Folder,
    Access,
    /// El fondo de un menú abierto (no deja pasar el clic) y cada opción.
    Menu,
    Item(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Menu {
    Agent,
    Model,
    Folder,
}

/// Una línea del texto tal como se dibujó: su principio, su fin, su arriba en pantalla y la x de
/// cada posición (para el ratón y ↑ ↓).
struct Line {
    start: usize,
    end: usize,
    y: f32,
    xs: Vec<(usize, f32)>,
}

/// El mensaje se escribe en grande mientras ocupe estas líneas; más largo, a tamaño de lectura.
const BIG_LINES: usize = 2;
/// Líneas que se ven del mensaje a tamaño de lectura, como mucho (luego se desplaza).
const MAX_LINES: usize = 10;

/// La letra de la pantalla: la del sistema y, para el mensaje corto, la del título.
const BODY: u8 = font::UI;
const HERO: u8 = font::UI | font::HERO;

/// Lo que tarda la vista en deslizarse hasta el cursor (o lo que pide la rueda de un ratón).
const GLIDE_MS: u64 = 160;
/// Un paso de las animaciones (120 Hz).
const FRAME_MS: u64 = 8;
/// La barra de desplazamiento se ve un momento tras moverse y luego se desvanece (como la de
/// los terminales).
const BAR_HOLD_MS: u64 = 700;
const BAR_FADE_MS: u64 = 220;

/// Un paso de la animación del botón del micrófono mientras se dicta (30 Hz: el nivel de la voz
/// no necesita más y cada frame cuesta).
const VOICE_FRAME_MS: u64 = 33;

/// El dictado por voz en marcha: dónde va lo dictado y cómo se dibuja el micrófono.
struct Dictation {
    phase: VoicePhase,
    since: Instant,
    /// El nivel del micrófono (los bits de un `f32` de 0 a 1), que deja el hilo del audio.
    level: Arc<AtomicU32>,
    /// Lo dictado ocupa `text[at..at + len]`, con los espacios que lo separan de lo de alrededor.
    at: usize,
    len: usize,
}

/// La vista deslizándose sola de `from` a `to` (en píxeles), desde `start`.
#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    start: Instant,
}

pub struct Home {
    text: String,
    /// Posición del cursor (en bytes, siempre en el límite de un carácter).
    cursor: usize,
    /// Todo el texto seleccionado (⌘A): lo siguiente que se escriba lo sustituye.
    all: bool,
    cwd: PathBuf,
    branch: Option<String>,
    /// Agentes instalados (índices de `LAUNCHERS`) y el elegido.
    agents: Vec<usize>,
    agent: usize,
    /// Modelos disponibles por agente y modelo elegido por binario (`None` = por defecto).
    models: HashMap<Agent, Vec<ModelOption>>,
    selected_models: HashMap<String, String>,
    models_loading: HashSet<Agent>,
    full: bool,
    menu: Option<Menu>,
    menu_sel: usize,
    menu_scroll: usize,
    menu_visible: usize,
    menu_wheel_acc: f32,
    projects: Vec<PathBuf>,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    lines: Vec<Line>,
    /// Cuánto se ha subido el mensaje, en píxeles, y la animación que lo mueve, si la hay.
    scroll: f32,
    glide: Option<Glide>,
    /// Lo que mide el mensaje entero, lo que se ve de él y una línea, del último dibujo.
    content_h: f32,
    view_h: f32,
    line_h: f32,
    /// El cursor y el largo del texto del último dibujo: si cambian, la vista va al cursor; si
    /// no, se queda donde la deje la rueda.
    seen: (usize, usize),
    /// Cuándo se movió con la rueda (o entró el ratón): la barra se ve un momento.
    scrolled_at: Option<Instant>,
    /// Columna (x) que se mantiene al subir y bajar de línea.
    goal_x: Option<f32>,
    /// Botones de los menús, para colgarlos de ellos, y si el de agentes se abrió desde el logo.
    agent_chip: Rect,
    model_chip: Rect,
    folder_chip: Rect,
    logo_rect: Rect,
    menu_at_logo: bool,
    dictation: Option<Dictation>,
}

impl Home {
    pub fn new(cwd: PathBuf) -> Home {
        let dirs = bin_dirs();
        let mut agents: Vec<usize> =
            (0..LAUNCHERS.len()).filter(|&i| find_bin(&dirs, LAUNCHERS[i].bin).is_some()).collect();
        // Si no se encuentra ninguno (instalado en otro sitio), se ofrecen todos: la shell sabrá.
        if agents.is_empty() {
            agents = (0..LAUNCHERS.len()).collect();
        }
        let (saved, full, selected_models) = load_prefs();
        // Cursor Agent pasó a ser Grok Build: quien lo tenía elegido sigue con él.
        let saved = saved.map(|b| if b == "cursor-agent" { "grok".to_string() } else { b });
        let agent = saved.and_then(|b| agents.iter().copied().find(|&i| LAUNCHERS[i].bin == b)).unwrap_or(agents[0]);
        let mut models = HashMap::new();
        for &i in &agents {
            let a = LAUNCHERS[i].agent;
            models.insert(a, menu_models(a, &models::instant_models(a), &selected_models));
        }
        let branch = git_branch(&cwd);
        Home {
            text: String::new(),
            cursor: 0,
            all: false,
            cwd,
            branch,
            agents,
            agent,
            models,
            selected_models,
            models_loading: HashSet::new(),
            full,
            menu: None,
            menu_sel: 0,
            menu_scroll: 0,
            menu_visible: 12,
            menu_wheel_acc: 0.0,
            projects: Vec::new(),
            hits: Vec::new(),
            hover: None,
            lines: Vec::new(),
            scroll: 0.0,
            glide: None,
            content_h: 0.0,
            view_h: 0.0,
            line_h: 0.0,
            seen: (0, 0),
            scrolled_at: None,
            goal_x: None,
            agent_chip: Rect::default(),
            model_chip: Rect::default(),
            folder_chip: Rect::default(),
            logo_rect: Rect::default(),
            menu_at_logo: false,
            dictation: None,
        }
    }

    fn save_prefs(&self) {
        let mut body = format!("agent={}\nfull={}\n", LAUNCHERS[self.agent].bin, u8::from(self.full));
        let mut entries: Vec<(&String, &String)> = self.selected_models.iter().collect();
        crate::sort::by(&mut entries, |a, b| a.0.cmp(b.0));
        for (bin, id) in entries {
            body.push_str(&format!("model.{bin}={id}\n"));
        }
        let _ = crate::os::write_private_cache(&prefs_path(), body.as_bytes());
    }

    pub fn current_agent(&self) -> Agent {
        LAUNCHERS[self.agent].agent
    }

    pub fn set_models(&mut self, agent: Agent, list: Vec<ModelOption>) {
        self.models_loading.remove(&agent);
        if !list.is_empty() {
            self.models.insert(agent, menu_models(agent, &list, &self.selected_models));
        }
        if self.menu == Some(Menu::Model) && self.current_agent() == agent {
            self.menu_sel = self.current_model_index();
            self.clamp_menu_scroll();
        }
    }

    pub fn set_models_loading(&mut self, agent: Agent, loading: bool) {
        if loading {
            self.models_loading.insert(agent);
        } else {
            self.models_loading.remove(&agent);
        }
    }

    fn agent_supports_model(&self) -> bool {
        LAUNCHERS[self.agent].model != ModelFlag::None
    }

    fn current_model_id(&self) -> Option<&str> {
        self.selected_models.get(LAUNCHERS[self.agent].bin).map(String::as_str)
    }

    fn current_model_list(&self) -> &[ModelOption] {
        self.models.get(&self.current_agent()).map_or(&[], Vec::as_slice)
    }

    fn current_model_index(&self) -> usize {
        match self.current_model_id() {
            None => 0,
            Some(id) => self.current_model_list().iter().position(|m| m.id == id).map_or(0, |i| i + 1),
        }
    }

    fn current_model_label(&self) -> String {
        match self.current_model_id() {
            None => t(S::HomeModelDefault).to_string(),
            Some(id) => self
                .current_model_list()
                .iter()
                .find(|m| m.id == id)
                .map_or_else(|| id.to_string(), |m| m.label.clone()),
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn set_cwd(&mut self, cwd: PathBuf) {
        self.branch = git_branch(&cwd);
        self.cwd = cwd;
    }

    pub fn set_projects(&mut self, projects: Vec<PathBuf>) {
        self.projects = projects;
        if self.menu == Some(Menu::Folder) {
            self.menu_sel = self.projects.iter().position(|p| *p == self.cwd).unwrap_or(0);
        }
    }

    /// Nombre del proyecto para el título: la carpeta, salvo que sea la home (o la raíz).
    fn project(&self) -> Option<String> {
        if self.cwd == config::home_dir() || self.cwd.parent().is_none() {
            return None;
        }
        self.cwd.file_name().map(|n| n.to_string_lossy().into_owned())
    }

    /// La orden que abre el agente elegido con lo escrito.
    pub fn launch_command(&self, shell: &str) -> String {
        LAUNCHERS[self.agent].command(self.text.trim(), self.full, self.current_model_id(), shell)
    }

    fn submit(&mut self) -> Intent {
        Intent::Launch
    }

    /// Dónde está el cursor del mensaje (y cuánto texto hay), si se ve: con todo seleccionado
    /// no hay. Si cambia, el parpadeo vuelve a empezar visible.
    pub fn caret(&self) -> Option<(usize, usize)> {
        (!self.all).then_some((self.cursor, self.text.len()))
    }

    /// Sin mensaje escrito ni dictado en marcha.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && !self.dictating()
    }

    // ───────────────────────── Dictado ─────────────────────────

    /// Empieza a dictar: lo que se diga irá donde está el cursor (o sustituirá a todo, si está
    /// seleccionado, como lo que se escribe).
    pub fn voice_begin(&mut self, level: Arc<AtomicU32>) {
        if self.all {
            self.text.clear();
            self.cursor = 0;
            self.all = false;
        }
        self.menu = None;
        let since = Instant::now();
        self.dictation = Some(Dictation { phase: VoicePhase::Asking, since, level, at: self.cursor, len: 0 });
    }

    pub fn voice_phase(&mut self, phase: VoicePhase) {
        if let Some(d) = self.dictation.as_mut() {
            d.phase = phase;
        }
    }

    /// Todo lo dictado hasta ahora (sustituye a lo de antes), separado por espacios de lo que
    /// haya alrededor. El cursor queda al final de lo dictado.
    pub fn voice_text(&mut self, said: &str) {
        let Some(d) = self.dictation.as_mut() else { return };
        let said: String = said.chars().filter(|c| !c.is_control()).collect();
        let said = said.trim();
        let (before, after) = (&self.text[..d.at], &self.text[d.at + d.len..]);
        let mut s = String::new();
        if !said.is_empty() && !before.is_empty() && !before.ends_with(char::is_whitespace) {
            s.push(' ');
        }
        s.push_str(said);
        let end = s.len();
        if !said.is_empty() && after.starts_with(char::is_alphanumeric) {
            s.push(' ');
        }
        self.text.replace_range(d.at..d.at + d.len, &s);
        d.len = s.len();
        self.cursor = d.at + end;
        self.goal_x = None;
    }

    /// Se ha dejado de dictar: lo dictado ya es texto normal.
    pub fn voice_end(&mut self) {
        self.dictation = None;
    }

    pub fn dictating(&self) -> bool {
        self.dictation.is_some()
    }

    /// El botón del micrófono está en `x, y` (pulsarlo no corta el dictado: lo para él).
    pub fn mic_at(&self, x: f32, y: f32) -> bool {
        self.menu.is_none() && self.hit_at(x, y) == Some(Hit::Mic)
    }

    /// Lo dictado, sin los espacios de alrededor (para subrayarlo mientras se oye).
    fn dictated(&self) -> Option<(usize, usize)> {
        let d = self.dictation.as_ref().filter(|d| d.len > 0)?;
        let s = &self.text[d.at..d.at + d.len];
        let lead = s.len() - s.trim_start().len();
        let trail = s.len() - s.trim_end().len();
        Some((d.at + lead, d.at + d.len - trail)).filter(|(a, b)| a < b)
    }

    // ───────────────────────── Edición ─────────────────────────

    /// Texto escrito, pegado o dictado.
    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect();
        let s = s.replace('\t', "    ");
        if self.all {
            self.text.clear();
            self.cursor = 0;
            self.all = false;
        }
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
        self.goal_x = None;
    }

    /// Ficheros adjuntos: sus rutas con `@` (relativas a la carpeta si están dentro), como las
    /// menciona Claude Code.
    pub fn add_paths(&mut self, paths: &[PathBuf]) {
        let mut s = String::new();
        if self.cursor > 0 && !self.text[..self.cursor].ends_with([' ', '\n']) {
            s.push(' ');
        }
        for p in paths {
            let rel = p.strip_prefix(&self.cwd).ok().filter(|r| !r.as_os_str().is_empty()).unwrap_or(p);
            let rel = rel.to_string_lossy();
            if rel.contains(' ') {
                s.push_str(&format!("@\"{rel}\" "));
            } else {
                s.push_str(&format!("@{rel} "));
            }
        }
        self.insert(&s);
    }

    /// Con todo seleccionado, borra todo: true si lo ha hecho.
    fn take_all(&mut self) -> bool {
        if !std::mem::take(&mut self.all) {
            return false;
        }
        self.text.clear();
        self.cursor = 0;
        true
    }

    fn delete(&mut self, from: usize, to: usize) {
        let (a, b) = (from.min(to), from.max(to));
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.goal_x = None;
    }

    fn move_to(&mut self, i: usize) -> Intent {
        self.cursor = i.min(self.text.len());
        self.all = false;
        self.goal_x = None;
        Intent::Redraw
    }

    /// Las líneas dibujadas, si siguen valiendo para el texto de ahora.
    fn laid(&self) -> Option<&[Line]> {
        let last = self.lines.last()?;
        (last.end <= self.text.len() && self.lines.iter().all(|l| self.text.is_char_boundary(l.start)))
            .then_some(&self.lines[..])
    }

    fn line_index(&self, i: usize) -> Option<usize> {
        let lines = self.laid()?;
        lines.iter().rposition(|l| l.start <= i)
    }

    fn x_in(line: &Line, i: usize) -> f32 {
        line.xs.iter().find(|(p, _)| *p >= i).or(line.xs.last()).map_or(0.0, |(_, x)| *x)
    }

    fn nearest_in(line: &Line, x: f32) -> usize {
        line.xs.iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(line.start, |(p, _)| *p)
    }

    /// Principio o fin de la línea (la que se ve) del cursor.
    fn line_edge(&self, end: bool) -> usize {
        match self.line_index(self.cursor).and_then(|i| self.laid().map(|l| &l[i])) {
            Some(l) if end => l.end,
            Some(l) => l.start,
            None if end => self.text[self.cursor..].find('\n').map_or(self.text.len(), |j| self.cursor + j),
            None => self.text[..self.cursor].rfind('\n').map_or(0, |j| j + 1),
        }
    }

    fn vertical(&mut self, down: bool) -> Intent {
        let Some(li) = self.line_index(self.cursor) else { return Intent::None };
        let lines = self.laid().unwrap_or_default();
        let x = self.goal_x.unwrap_or_else(|| Self::x_in(&lines[li], self.cursor));
        let to = match (down, li) {
            (true, li) if li + 1 < lines.len() => Self::nearest_in(&lines[li + 1], x),
            (true, _) => self.text.len(),
            (false, 0) => 0,
            (false, li) => Self::nearest_in(&lines[li - 1], x),
        };
        self.cursor = to;
        self.all = false;
        self.goal_x = Some(x);
        Intent::Redraw
    }

    // ───────────────────────── Teclado ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        if self.menu.is_some() {
            return self.menu_key(ev);
        }
        let (ctrl, alt, shift) = (mods.control_key(), mods.alt_key(), mods.shift_key());
        let named = match &ev.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        match named {
            Some(NamedKey::Enter) if shift || alt => {
                self.insert("\n");
                return Intent::Redraw;
            },
            Some(NamedKey::Enter) => return self.submit(),
            Some(NamedKey::Escape) => {
                return if self.all {
                    self.all = false;
                    Intent::Redraw
                } else if self.text.is_empty() {
                    Intent::Terminal
                } else {
                    Intent::None
                };
            },
            Some(NamedKey::Backspace) => {
                if !self.take_all() && self.cursor > 0 {
                    let from = if alt || ctrl {
                        word_left(&self.text, self.cursor)
                    } else {
                        prev_char(&self.text, self.cursor)
                    };
                    self.delete(from, self.cursor);
                }
                return Intent::Redraw;
            },
            Some(NamedKey::Delete) => {
                if !self.take_all() && self.cursor < self.text.len() {
                    let to = if alt { word_right(&self.text, self.cursor) } else { next_char(&self.text, self.cursor) };
                    self.delete(self.cursor, to);
                }
                return Intent::Redraw;
            },
            Some(NamedKey::ArrowLeft) => {
                let to = if alt { word_left(&self.text, self.cursor) } else { prev_char(&self.text, self.cursor) };
                return self.move_to(if self.all { 0 } else { to });
            },
            Some(NamedKey::ArrowRight) => {
                let to = if alt { word_right(&self.text, self.cursor) } else { next_char(&self.text, self.cursor) };
                return self.move_to(if self.all { self.text.len() } else { to });
            },
            Some(NamedKey::ArrowUp) => return self.vertical(false),
            Some(NamedKey::ArrowDown) => return self.vertical(true),
            Some(NamedKey::Home) => return self.move_to(self.line_edge(false)),
            Some(NamedKey::End) => return self.move_to(self.line_edge(true)),
            // ⇥ cambia de agente (⇧⇥, hacia atrás).
            Some(NamedKey::Tab) => {
                let n = self.agents.len();
                let i = self.agents.iter().position(|&a| a == self.agent).unwrap_or(0);
                self.agent = self.agents[if shift { (i + n - 1) % n } else { (i + 1) % n }];
                self.save_prefs();
                let a = self.current_agent();
                return if models::supports_cli_fetch(a) { Intent::LoadModels(a) } else { Intent::Redraw };
            },
            Some(NamedKey::Space) if !ctrl => {
                self.insert(" ");
                return Intent::Redraw;
            },
            _ => {},
        }
        if ctrl {
            // Los atajos de edición de la shell (emacs).
            let c = match ev.key_without_modifiers().as_ref() {
                Key::Character(c) => c.to_lowercase(),
                _ => return Intent::None,
            };
            let line_start = self.text[..self.cursor].rfind('\n').map_or(0, |j| j + 1);
            let line_end = self.text[self.cursor..].find('\n').map_or(self.text.len(), |j| self.cursor + j);
            match c.as_str() {
                "a" => return self.move_to(line_start),
                "e" => return self.move_to(line_end),
                "b" => return self.move_to(prev_char(&self.text, self.cursor)),
                "f" => return self.move_to(next_char(&self.text, self.cursor)),
                "u" => self.delete(line_start, self.cursor),
                "k" => self.delete(self.cursor, line_end),
                "w" => self.delete(word_left(&self.text, self.cursor), self.cursor),
                "j" => self.insert("\n"),
                _ => return Intent::None,
            }
            self.all = false;
            return Intent::Redraw;
        }
        match ev.text.as_deref() {
            Some(s) if !s.is_empty() && !s.chars().all(char::is_control) => {
                self.insert(s);
                Intent::Redraw
            },
            _ => Intent::None,
        }
    }

    /// Atajos con ⌘ de la edición: `None` si no son suyos (⌘T, ⌘W… siguen siendo de la App).
    pub fn cmd_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Option<Intent> {
        if mods.control_key() || mods.alt_key() || self.menu.is_some() {
            return None;
        }
        let shift = mods.shift_key();
        if let Key::Named(n) = &ev.logical_key {
            return match n {
                NamedKey::Backspace => {
                    if !self.take_all() {
                        let start = self.line_edge(false);
                        self.delete(start, self.cursor);
                    }
                    Some(Intent::Redraw)
                },
                NamedKey::ArrowLeft if !shift => Some(self.move_to(self.line_edge(false))),
                NamedKey::ArrowRight if !shift => Some(self.move_to(self.line_edge(true))),
                NamedKey::ArrowUp if !shift => Some(self.move_to(0)),
                NamedKey::ArrowDown if !shift => Some(self.move_to(self.text.len())),
                NamedKey::Enter => Some(self.submit()),
                _ => None,
            };
        }
        let key = match ev.key_without_modifiers().as_ref() {
            Key::Character(c) => c.to_lowercase(),
            _ => return None,
        };
        match key.as_str() {
            "a" if !shift => {
                self.all = !self.text.is_empty();
                Some(Intent::Redraw)
            },
            "c" if !shift && self.all => Some(Intent::Copy(self.text.clone())),
            "x" if !shift && self.all => {
                let t = std::mem::take(&mut self.text);
                self.cursor = 0;
                self.all = false;
                Some(Intent::Copy(t))
            },
            // Lo del terminal de debajo, que no se ve: copiar su selección, buscar, limpiar…
            "c" | "x" | "f" | "g" | "k" => Some(Intent::None),
            _ => None,
        }
    }

    /// Acciones de edición/navegación disparadas desde la barra de menús.
    pub fn menu_edit(&mut self, cmd: &str) -> Option<Intent> {
        if self.menu.is_some() {
            return None;
        }
        match cmd {
            "a" => {
                self.all = !self.text.is_empty();
                Some(Intent::Redraw)
            },
            "c" if self.all => Some(Intent::Copy(self.text.clone())),
            "x" if self.all => {
                let t = std::mem::take(&mut self.text);
                self.cursor = 0;
                self.all = false;
                Some(Intent::Copy(t))
            },
            "up" => Some(self.move_to(0)),
            "down" => Some(self.move_to(self.text.len())),
            _ => None,
        }
    }

    fn menu_len(&self) -> usize {
        match self.menu {
            Some(Menu::Agent) => self.agents.len(),
            Some(Menu::Model) => self.current_model_list().len() + 1,
            Some(Menu::Folder) => self.projects.len() + 1,
            None => 0,
        }
    }

    fn clamp_menu_scroll(&mut self) {
        let len = self.menu_len();
        let vis = self.menu_visible.max(1);
        let max_scroll = len.saturating_sub(vis);
        if self.menu_sel < self.menu_scroll {
            self.menu_scroll = self.menu_sel;
        } else if self.menu_sel >= self.menu_scroll + vis {
            self.menu_scroll = self.menu_sel + 1 - vis;
        }
        self.menu_scroll = self.menu_scroll.min(max_scroll);
    }

    fn menu_key(&mut self, ev: &KeyEvent) -> Intent {
        let n = self.menu_len().max(1);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape | NamedKey::Tab) => self.menu = None,
            Key::Named(NamedKey::ArrowDown) => {
                self.menu_sel = (self.menu_sel + 1) % n;
                self.clamp_menu_scroll();
            },
            Key::Named(NamedKey::ArrowUp) => {
                self.menu_sel = (self.menu_sel + n - 1) % n;
                self.clamp_menu_scroll();
            },
            Key::Named(NamedKey::Enter | NamedKey::Space) => return self.pick(self.menu_sel),
            _ => return Intent::None,
        }
        Intent::Redraw
    }

    fn open_menu(&mut self, m: Menu) {
        self.menu = Some(m);
        self.menu_scroll = 0;
        self.menu_wheel_acc = 0.0;
        self.menu_sel = match m {
            Menu::Agent => self.agents.iter().position(|&a| a == self.agent).unwrap_or(0),
            Menu::Model => self.current_model_index(),
            Menu::Folder => self.projects.iter().position(|p| *p == self.cwd).unwrap_or(0),
        };
        self.clamp_menu_scroll();
    }

    fn pick(&mut self, i: usize) -> Intent {
        let menu = self.menu.take();
        match menu {
            Some(Menu::Agent) => {
                if let Some(&a) = self.agents.get(i) {
                    self.agent = a;
                    self.save_prefs();
                }
                let a = self.current_agent();
                if models::supports_cli_fetch(a) {
                    Intent::LoadModels(a)
                } else {
                    Intent::Redraw
                }
            },
            Some(Menu::Model) => {
                let bin = LAUNCHERS[self.agent].bin;
                if i == 0 {
                    self.selected_models.remove(bin);
                } else if let Some(opt) = self.current_model_list().get(i - 1) {
                    self.selected_models.insert(bin.to_string(), opt.id.clone());
                }
                self.save_prefs();
                Intent::Redraw
            },
            Some(Menu::Folder) => match self.projects.get(i) {
                Some(p) if *p == self.cwd => Intent::Redraw,
                Some(p) => Intent::Cd(p.clone()),
                None => Intent::ChooseFolder,
            },
            None => Intent::None,
        }
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Ratón encima: devuelve si hay que repintar y el cursor.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let changed = hit != self.hover;
        // Al entrar en el mensaje, si no cabe, la barra se asoma (como en macOS).
        if changed && hit == Some(Hit::Input) && self.max_scroll() > 0.0 {
            self.scrolled_at = Some(Instant::now());
        }
        self.hover = hit;
        let icon = match hit {
            Some(Hit::Input) => CursorIcon::Text,
            Some(Hit::Menu) | None => CursorIcon::Default,
            Some(_) => CursorIcon::Pointer,
        };
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub fn press(&mut self, x: f32, y: f32) -> Intent {
        let hit = self.hit_at(x, y);
        if self.menu.is_some() {
            return match hit {
                Some(Hit::Item(i)) => self.pick(i),
                Some(Hit::Menu) => Intent::None,
                _ => {
                    self.menu = None;
                    Intent::Redraw
                },
            };
        }
        match hit {
            None | Some(Hit::Menu | Hit::Item(_)) => Intent::None,
            Some(Hit::Terminal) => Intent::Terminal,
            Some(Hit::Input) => {
                let at = self.laid().and_then(|lines| {
                    let line = lines.iter().rev().find(|l| y >= l.y).or(lines.first())?;
                    Some(Self::nearest_in(line, x))
                });
                if let Some(i) = at {
                    self.move_to(i);
                }
                Intent::Redraw
            },
            Some(Hit::Attach) => Intent::Attach,
            Some(Hit::Mic) => Intent::Dictate,
            Some(Hit::Send) => self.submit(),
            Some(h @ (Hit::Agent | Hit::Logo)) => {
                self.open_menu(Menu::Agent);
                self.menu_at_logo = h == Hit::Logo;
                Intent::Redraw
            },
            Some(Hit::Model) => {
                self.open_menu(Menu::Model);
                let a = self.current_agent();
                if models::supports_cli_fetch(a) {
                    Intent::LoadModels(a)
                } else {
                    Intent::Redraw
                }
            },
            Some(Hit::Folder) => {
                self.open_menu(Menu::Folder);
                Intent::FolderMenu
            },
            Some(Hit::Access) => {
                self.full = !self.full;
                self.save_prefs();
                Intent::Redraw
            },
        }
    }

    // ───────────────────────── Desplazamiento ─────────────────────────

    fn max_scroll(&self) -> f32 {
        (self.content_h - self.view_h).max(0.0)
    }

    /// Dónde está la vista ahora (a mitad de la animación, si la hay).
    fn scroll_now(&mut self, now: Instant) -> f32 {
        if let Some(g) = self.glide {
            let t = now.saturating_duration_since(g.start).as_secs_f32() * 1000.0 / GLIDE_MS as f32;
            if t >= 1.0 {
                self.scroll = g.to;
                self.glide = None;
            } else {
                // Sale rápido y frena al llegar.
                let e = 1.0 - (1.0 - t).powi(3);
                self.scroll = g.from + (g.to - g.from) * e;
            }
        }
        self.scroll
    }

    /// Adónde va la vista (donde está, si no se mueve).
    fn scroll_target(&self) -> f32 {
        self.glide.map_or(self.scroll, |g| g.to)
    }

    /// Lleva la vista a `to` deslizándose.
    fn glide_to(&mut self, to: f32, now: Instant) {
        let to = to.clamp(0.0, self.max_scroll());
        let from = self.scroll_now(now);
        // Sin animaciones, de golpe.
        let glide = (to - from).abs() >= 0.5 && !crate::anim::off();
        self.glide = glide.then_some(Glide { from, to, start: now });
        if self.glide.is_none() {
            self.scroll = to;
        }
    }

    /// Rueda o trackpad sobre la pantalla: mueve el menú abierto o el mensaje si no cabe.
    /// true si hay que repintar.
    pub fn wheel(&mut self, delta: MouseScrollDelta) -> bool {
        if self.menu.is_some() {
            let max = self.menu_len().saturating_sub(self.menu_visible.max(1));
            if max == 0 {
                return false;
            }
            let step: isize = match delta {
                MouseScrollDelta::LineDelta(_, dy) => {
                    if dy > 0.0 {
                        -1
                    } else if dy < 0.0 {
                        1
                    } else {
                        0
                    }
                },
                MouseScrollDelta::PixelDelta(p) => {
                    self.menu_wheel_acc -= p.y as f32;
                    let row = self.line_h.max(24.0);
                    let s = (self.menu_wheel_acc / row).trunc() as isize;
                    self.menu_wheel_acc -= s as f32 * row;
                    s
                },
            };
            if step == 0 {
                return false;
            }
            let next = (self.menu_scroll as isize + step).clamp(0, max as isize) as usize;
            if next != self.menu_scroll {
                self.menu_scroll = next;
                return true;
            }
            return false;
        }
        if self.max_scroll() <= 0.0 {
            return false;
        }
        let now = Instant::now();
        match delta {
            // Un ratón de los de muescas: tres líneas, deslizándose.
            MouseScrollDelta::LineDelta(_, dy) => self.glide_to(self.scroll_target() - dy * 3.0 * self.line_h, now),
            // El trackpad ya llega suave (con la inercia de macOS): se sigue tal cual.
            MouseScrollDelta::PixelDelta(p) => {
                let from = self.scroll_now(now);
                self.glide = None;
                self.scroll = (from - p.y as f32).clamp(0.0, self.max_scroll());
            },
        }
        self.scrolled_at = Some(now);
        true
    }

    /// Opacidad de la barra de desplazamiento (0 = no se ve), con una curva que frena al final.
    fn bar_alpha(&self, now: Instant) -> f32 {
        let Some(since) = self.scrolled_at else { return 0.0 };
        let ms = now.saturating_duration_since(since).as_millis() as u64;
        match ms.checked_sub(BAR_HOLD_MS) {
            None => 1.0,
            // Sin animaciones se quita sin fundirse.
            Some(_) if crate::anim::off() => 0.0,
            Some(f) => (1.0 - (f as f32 / BAR_FADE_MS as f32).min(1.0)).powi(2),
        }
    }

    /// La vista deslizándose o la barra desvaneciéndose: un número que cambia con cada paso y
    /// cuándo toca el siguiente (como `Pane::scrollbar`). `None` si está quieta.
    pub fn scroll_wake(&self) -> Option<(u64, Instant)> {
        let scroll = self.scroll_only_wake();
        // Mientras se dicta, el micrófono se mueve con la voz: un frame por paso.
        let Some(d) = &self.dictation else { return scroll };
        let ms = d.since.elapsed().as_millis() as u64;
        let step = ms / VOICE_FRAME_MS + 1;
        let voice = ((step << 32) | 1, d.since + Duration::from_millis(step * VOICE_FRAME_MS));
        Some(scroll.map_or(voice, |(a, t)| (a.wrapping_add(voice.0), t.min(voice.1))))
    }

    fn scroll_only_wake(&self) -> Option<(u64, Instant)> {
        let now = Instant::now();
        if let Some(g) = self.glide {
            let step = now.saturating_duration_since(g.start).as_millis() as u64 / FRAME_MS + 1;
            return Some((step << 16, g.start + Duration::from_millis(step * FRAME_MS)));
        }
        let since = self.scrolled_at?;
        let ms = now.saturating_duration_since(since).as_millis() as u64;
        match ms.checked_sub(BAR_HOLD_MS) {
            None => Some((1, since + Duration::from_millis(BAR_HOLD_MS))),
            Some(f) if f < BAR_FADE_MS && !crate::anim::off() => {
                let step = f / FRAME_MS + 1;
                Some((step + 1, since + Duration::from_millis(BAR_HOLD_MS + step * FRAME_MS)))
            },
            Some(_) => None,
        }
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// Dibuja la pantalla en `rect`. Devuelve dónde está el cursor (para el método de entrada).
    ///
    /// No hay caja de mensaje: el título es el mensaje. Se escribe en grande donde pone
    /// «¿Qué construimos en …?» y el logo del agente hace de prompt, colgado a la izquierda del
    /// texto como el `$` de la shell. Encima, dónde se trabaja (carpeta y rama) y la salida a la
    /// terminal; debajo, cómo se lanza (agente y permisos), adjuntar, dictar y la tecla ⏎.
    pub fn draw(&mut self, ctx: &mut Ctx, rect: Rect, focused: bool, preedit: Option<&str>) -> Option<(f32, f32)> {
        self.hits.clear();
        let theme = ctx.theme;
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        if rect.w < cw * 16.0 || rect.h < ctx.fonts.cell_h * 6.0 {
            return None;
        }
        let u = ctx.fonts.cell(BODY).h;
        let hero = ctx.fonts.cell(HERO);

        // La columna del texto, centrada; el canal del prompt (logo e iconos) cuelga a su izquierda.
        let logo_big = (hero.h * 0.6).round();
        let gutter = (logo_big + u * 0.7).round();
        let margin = (cw * 3.0).round();
        let text_w = (cw * 80.0).min(rect.w - 2.0 * margin - gutter).round();
        let tx = (rect.x + (rect.w - text_w) / 2.0).max(rect.x + margin + gutter).round();

        // El mensaje, con lo que se esté componiendo (acentos, el dictado…) en su sitio.
        let pre = preedit.filter(|p| !p.is_empty());
        let shown = match pre {
            Some(p) => format!("{}{}{}", &self.text[..self.cursor], p, &self.text[self.cursor..]),
            None => self.text.clone(),
        };
        let caret = self.cursor + pre.map_or(0, str::len);

        let row_h = (u * 1.5).round();
        let bar_h = (u * 2.0).round();
        let (gap_top, gap_bottom) = ((u * 1.3).round(), (u * 1.5).round());
        let fixed = row_h + gap_top + gap_bottom + bar_h;
        let hero_line = (hero.h * 1.1).round();
        // En grande mientras quepa en `BIG_LINES` líneas (y en el panel); si no, a tamaño de lectura.
        let big_lines = wrap(ctx.fonts, &shown, text_w, HERO);
        let big = big_lines.len() <= BIG_LINES && fixed + BIG_LINES as f32 * hero_line + u <= rect.h;
        let (style, wrapped, line_h) = if big {
            (HERO, big_lines, hero_line)
        } else {
            (BODY, wrap(ctx.fonts, &shown, text_w, BODY), (u * 1.3).round())
        };
        let cell = ctx.fonts.cell(style);
        let fit_lines = ((rect.h - fixed - u) / line_h).floor().max(1.0) as usize;
        let n = wrapped.len().clamp(1, MAX_LINES.min(fit_lines));
        let input_h = n as f32 * line_h;

        // Arriba queda donde estaría con una línea en grande: al escribir, crece hacia abajo (y
        // sube solo si no cabe).
        let nominal = fixed + hero_line;
        let group = fixed + input_h;
        let top = rect.y + ((rect.h - nominal) * 0.42).max(u * 0.5);
        let y0 = top.min(rect.y + rect.h - u * 0.5 - group).max(rect.y + u * 0.5).round();

        // El eje del canal: el centro del logo en grande.
        let axis = tx - (gutter - logo_big) - logo_big / 2.0;
        self.draw_context(ctx, tx, text_w, axis, y0, row_h);
        let iy = y0 + row_h + gap_top;
        let pad = (u * 0.4).round();
        self.hits.push((Rect::new(tx - gutter, iy - pad, text_w + gutter, input_h + 2.0 * pad), Hit::Input));

        // El texto, desplazado por píxeles. Si el cursor o el texto han cambiado, la vista se
        // desliza hasta la línea del cursor; si no, se queda donde la deje la rueda.
        let now = Instant::now();
        self.content_h = wrapped.len() as f32 * line_h;
        self.view_h = input_h;
        self.line_h = line_h;
        let cl = line_of(&wrapped, caret);
        if (caret, shown.len()) != self.seen {
            self.seen = (caret, shown.len());
            let (top, bottom) = (cl as f32 * line_h, (cl + 1) as f32 * line_h);
            let at = self.scroll_target();
            let to = if top < at {
                top
            } else if bottom > at + self.view_h {
                bottom - self.view_h
            } else {
                at
            };
            if (to - at).abs() >= 0.5 {
                self.glide_to(to, now);
            }
        }
        let max = self.max_scroll();
        if let Some(g) = self.glide.as_mut() {
            g.to = g.to.min(max);
        }
        let scroll = self.scroll_now(now).clamp(0.0, max);
        self.scroll = scroll;

        let dy = ((line_h - cell.h) / 2.0).round();
        // Lo que se ve del texto y, por el lado en el que queda texto escondido, cómo se
        // desvanece contra el borde (más cuanto más queda, hasta una línea).
        let band = ((iy - pad).round(), (iy + self.view_h + pad).round());
        let (ft, fb) = (line_h.min(scroll), line_h.min(max - scroll));
        let ease = |d: f32, w: f32| {
            if w < 0.5 {
                return 1.0;
            }
            let t = (d / w).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let fade = move |y: f32| ease(y - band.0, ft).min(ease(band.1 - y, fb));
        let faded = |c: Color, y: f32| Color([c.0[0], c.0[1], c.0[2], c.0[3] * fade(y)]);
        let clip = |y: f32, h: f32| {
            let (a, b) = (y.max(band.0), (y + h).min(band.1));
            (b > a).then_some((a, b - a))
        };
        let line = (s * 0.5).round().max(1.0);
        let under = match pre {
            Some(p) => Some((self.cursor, self.cursor + p.len(), theme.fg)),
            None => self.dictated().map(|(a, b)| (a, b, theme.muted.alpha(0.7))),
        };
        // Con el modo directo se tapa el mensaje entero, no cada línea: una clave partida por el
        // ajuste no se reconocería. Tiene los mismos caracteres, pero no los mismos bytes.
        let hidden = match ctx.shown(&shown) {
            std::borrow::Cow::Owned(h) => Some(h),
            std::borrow::Cow::Borrowed(_) => None,
        };
        let mut lines = Vec::with_capacity(wrapped.len());
        let mut caret_at = None;
        for (i, &(a, b)) in wrapped.iter().enumerate() {
            let ly = (iy + i as f32 * line_h - scroll).round();
            let visible = ly + line_h > band.0 && ly < band.1;
            let mut xs = Vec::with_capacity(b - a + 1);
            let mut x = tx;
            for (j, c) in shown[a..b].char_indices() {
                xs.push((a + j, x));
                x += ctx.fonts.advance(c, style);
            }
            xs.push((b, x));
            if visible {
                if self.all && !self.text.is_empty() {
                    if let Some((y, h)) = clip(ly, line_h) {
                        let w = (x - tx).max(cw * 0.5);
                        ctx.frame.rect(L_TERM, tx, y, w, h, faded(theme.selection, y + h / 2.0));
                    }
                }
                let text = match &hidden {
                    Some(h) => {
                        let (skip, n) = (shown[..a].chars().count(), shown[a..b].chars().count());
                        std::borrow::Cow::Owned(h.chars().skip(skip).take(n).collect())
                    },
                    None => std::borrow::Cow::Borrowed(&shown[a..b]),
                };
                ctx.text_band(L_TERM, tx, ly + dy, &text, theme.fg, style, band, fade);
                // Lo que se compone, subrayado (y lo que se dicta, más suave, mientras se oye).
                if let Some((ua, ub, ink)) = under {
                    let (pa, pb) = (ua.max(a), ub.min(b));
                    let uy = ly + dy + cell.baseline + 2.0 * line;
                    if let (true, Some((y, h))) = (pa < pb, clip(uy, 2.0 * line)) {
                        let l = Line { start: a, end: b, y: ly, xs: xs.clone() };
                        let (xa, xb) = (Self::x_in(&l, pa), Self::x_in(&l, pb));
                        ctx.frame.rect(L_TERM, xa, y, xb - xa, h, faded(ink, y));
                    }
                }
                if i == cl {
                    let l = Line { start: a, end: b, y: ly, xs };
                    caret_at = Some((Self::x_in(&l, caret), ly));
                    lines.push(l);
                    continue;
                }
            }
            lines.push(Line { start: a, end: b, y: ly, xs });
        }
        if pre.is_none() {
            self.lines = lines;
        }
        if shown.is_empty() {
            let listening = self.dictation.as_ref().is_some_and(|d| d.phase != VoicePhase::Finishing);
            let ph = if listening {
                ctx.fit(t(S::HomeListening), text_w, style)
            } else {
                self.placeholder(ctx, text_w, style)
            };
            ctx.text(L_TERM, tx, iy + dy, &ph, theme.muted, style);
        }
        if let (true, Some((cx, cy))) = (focused && !self.all, caret_at) {
            let ch = (cell.h * if big { 0.92 } else { 1.05 }).round();
            if let Some((y, h)) = clip(cy + ((line_h - ch) / 2.0).round(), ch) {
                let (x, w) = (cx.round(), (s * if big { 1.5 } else { 1.0 }).round().max(1.0));
                ctx.frame.rect(L_CURSOR, x, y, w, h, faded(theme.fg, y + h / 2.0));
                ctx.frame.cursor_cell = Some([x, y, w, h]);
            }
        }

        // El prompt: el logo del agente, en el canal, a la altura de las mayúsculas de la
        // primera línea que se ve.
        let logo = if big { logo_big } else { (u * 0.95).round() };
        let cap = ctx.renderer.glyph(ctx.fonts, 'H', style).map_or(cell.h * 0.6, |g| g.top);
        let lx = (axis - logo / 2.0).round();
        let ly = (iy + dy + cell.baseline - cap / 2.0 - logo / 2.0).round();
        let lr = Rect::new(lx - pad / 2.0, ly - pad / 2.0, logo + pad, logo + pad);
        if !self.hover_bg(ctx, lr, Hit::Logo) && self.menu == Some(Menu::Agent) && self.menu_at_logo {
            ctx.rounded(L_TERM, lr, (lr.h * 0.3).round(), theme.fg.alpha(0.08));
        }
        let agent = LAUNCHERS[self.agent].agent;
        let (ink, own) = ctx.renderer.logo(agent, logo as u32);
        for g in [ink, own].into_iter().flatten() {
            ctx.frame.glyph(L_TERM, &g, lx, ly, theme.fg);
        }
        self.logo_rect = lr;
        self.hits.push((lr, Hit::Logo));

        // La barra de desplazamiento: fina, a la derecha del texto y solo un momento tras moverse.
        let alpha = self.bar_alpha(now);
        if max > 0.0 && alpha > 0.0 {
            let w = (4.0 * s).round();
            let thumb_h = (self.view_h * self.view_h / self.content_h).max(20.0 * s).min(self.view_h);
            let y = (iy + (self.view_h - thumb_h) * (scroll / max)).round();
            let thumb = Rect::new(tx + text_w + (u * 0.6).round(), y, w, thumb_h.round());
            ctx.rounded(L_TERM, thumb, w / 2.0, theme.fg.alpha(0.3 * alpha));
        }

        self.draw_controls(ctx, tx, text_w, iy + input_h + gap_bottom, bar_h, bg);
        if let Some(m) = self.menu {
            self.draw_menu(ctx, rect, m, bg);
        }
        caret_at.map(|(x, y)| (x, y + dy))
    }

    /// «¿Qué construimos en proyecto?», con el nombre recortado si no cabe.
    fn placeholder(&self, ctx: &Ctx, w: f32, style: u8) -> String {
        if let Some(name) = self.project() {
            let (before, after) = (t(S::HomeTitleBefore), t(S::HomeTitleAfter));
            let room = w - ctx.text_width_in(before, style) - ctx.text_width_in(after, style);
            if room >= ctx.fonts.cell_w * 12.0 {
                return format!("{before}{}{after}", ctx.fit(&name, room, style));
            }
        }
        ctx.fit(t(S::HomeTitleAlone), w, style)
    }

    /// Fondo de un botón bajo el ratón.
    fn hover_bg(&self, ctx: &mut Ctx, r: Rect, hit: Hit) -> bool {
        let over = self.hover == Some(hit) && self.menu.is_none();
        if over {
            ctx.rounded(L_TERM, r, (r.h * 0.3).round(), ctx.theme.fg.alpha(0.08));
        }
        over
    }

    /// El micrófono. Mientras se dicta deja de ser un icono: una tecla roja encendida con las
    /// ondas de lo que oye (se mueven con la voz) y un pulso que sale de ella. Pidiendo permiso,
    /// las ondas esperan; al acabar, se aplanan.
    fn mic_button(&mut self, ctx: &mut Ctx, r: Rect, bg: Color) {
        let Some(d) = &self.dictation else { return self.icon_button(ctx, r, Icon::Mic, Hit::Mic) };
        let theme = ctx.theme;
        // Sin animaciones, sin pulso ni ondas que se muevan solas: las barras solo siguen la voz.
        let still = crate::anim::off();
        let t = if still { 0.0 } else { d.since.elapsed().as_secs_f32() };
        let level = f32::from_bits(d.level.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let over = self.hover == Some(Hit::Mic) && self.menu.is_none();
        let red = Color([theme.error.0[0], theme.error.0[1], theme.error.0[2], 1.0]);
        let radius = (r.h * 0.28).round();
        let grow = |r: Rect, g: f32| Rect::new(r.x - g, r.y - g, r.w + 2.0 * g, r.h + 2.0 * g);
        let (fill, ink) = match d.phase {
            VoicePhase::Listening => {
                // El pulso: un anillo que sale cada 1,6 s y se desvanece al alejarse.
                if !still {
                    let p = (t / 1.6).fract();
                    let g = (r.h * 0.42 * p).round();
                    ctx.rounded(L_TERM, grow(r, g), radius + g, red.alpha(0.3 * (1.0 - p).powi(2)));
                }
                // Y el halo, que crece con la voz.
                let g = (r.h * 0.2 * level).round();
                if g >= 1.0 {
                    ctx.rounded(L_TERM, grow(r, g), radius + g, red.alpha(0.22));
                }
                (if over { red.mix(bg, 0.18) } else { red }, Color([1.0, 1.0, 1.0, 1.0]))
            },
            VoicePhase::Asking => (bg.mix(red, 0.22), red),
            VoicePhase::Finishing => (bg.mix(red, 0.4), Color([1.0, 1.0, 1.0, 0.9])),
        };
        ctx.rounded(L_TERM, r, radius, fill);
        // Cuatro barras: las de dentro más altas, cada una con su fase.
        const WEIGHT: [f32; 4] = [0.62, 1.0, 0.86, 0.55];
        let bw = (r.w * 0.09).round().max(2.0);
        let gap = (bw * 0.9).round().max(1.0);
        let total = 4.0 * bw + 3.0 * gap;
        let (min_h, max_h) = (bw, (r.h * 0.56).round());
        let x0 = (r.x + (r.w - total) / 2.0).round();
        let cy = r.y + r.h / 2.0;
        for (i, w) in WEIGHT.iter().enumerate() {
            let f = i as f32;
            let a = match d.phase {
                VoicePhase::Listening => {
                    let wobble = if still { 1.0 } else { 0.6 + 0.4 * (t * 9.0 + f * 1.7).sin() };
                    let voice = level.powf(0.8) * w * wobble;
                    // En silencio, una ola lenta recorre las barras: se ve que espera a que hables.
                    let idle = if still { 0.1 } else { 0.25 * (0.5 + 0.5 * (t * 4.0 - f * 1.1).sin()).powi(2) };
                    voice.max(idle)
                },
                VoicePhase::Asking if still => 0.15,
                VoicePhase::Asking => 0.3 * (0.5 + 0.5 * (t * 5.0 - f * 0.8).sin()),
                VoicePhase::Finishing => 0.0,
            };
            let h = (min_h + (max_h - min_h) * a.clamp(0.0, 1.0)).round();
            let bx = x0 + f * (bw + gap);
            ctx.rounded(L_TERM, Rect::new(bx, (cy - h / 2.0).round(), bw, h), bw / 2.0, ink);
        }
        self.hits.push((r, Hit::Mic));
    }

    fn icon_button(&mut self, ctx: &mut Ctx, r: Rect, icon: Icon, hit: Hit) {
        let over = self.hover_bg(ctx, r, hit);
        let px = (r.h * 0.56).round() as u32;
        if let Some(g) = ctx.renderer.icon(icon, px) {
            let ix = (r.x + (r.w - px as f32) / 2.0).round();
            let iy = (r.y + (r.h - px as f32) / 2.0).round();
            let theme = ctx.theme;
            ctx.frame.glyph(L_TERM, &g, ix, iy, if over { theme.fg } else { theme.muted });
        }
        self.hits.push((r, hit));
    }

    /// Una etiqueta con su icono (y su fondo al pasar el ratón, si se puede pulsar). `x` es donde
    /// empieza el icono y `igap`, lo que lo separa del texto (`None`: lo de siempre); el fondo
    /// sobresale `cp` por cada lado.
    #[allow(clippy::too_many_arguments)]
    fn chip(
        &mut self,
        ctx: &mut Ctx,
        x: f32,
        y: f32,
        h: f32,
        icon: Option<Icon>,
        igap: Option<f32>,
        text: &str,
        hit: Option<Hit>,
    ) -> Rect {
        let theme = ctx.theme;
        let u = ctx.fonts.cell(BODY).h;
        let (cp, isz) = ((u * 0.4).round(), (u * 0.85).round());
        let igap = igap.unwrap_or((u * 0.35).round());
        let iw = icon.map_or(0.0, |_| isz + igap);
        let r = Rect::new((x - cp).round(), y, (2.0 * cp + iw + ctx.text_width_in(text, BODY)).round(), h);
        let over = hit.is_some_and(|h| self.hover_bg(ctx, r, h));
        let open = self.menu == Some(Menu::Folder) && hit == Some(Hit::Folder);
        if open {
            ctx.rounded(L_TERM, r, (r.h * 0.3).round(), theme.fg.alpha(0.08));
        }
        let color = if over || open { theme.fg } else { theme.muted };
        if let Some(g) = icon.and_then(|i| ctx.renderer.icon(i, isz as u32)) {
            ctx.frame.glyph(L_TERM, &g, r.x + cp, (y + (h - isz) / 2.0).round(), color);
        }
        ctx.text(L_TERM, r.x + cp + iw, (y + (h - u) / 2.0).round(), text, color, BODY);
        if let Some(h) = hit {
            self.hits.push((r, h));
        }
        r
    }

    /// Ancho de lo que dibuja `chip`, sin los márgenes del fondo.
    fn chip_w(ctx: &Ctx, icon: bool, text: &str) -> f32 {
        let u = ctx.fonts.cell(BODY).h;
        let iw = if icon { (u * 0.85).round() + (u * 0.35).round() } else { 0.0 };
        iw + ctx.text_width_in(text, BODY)
    }

    /// Encima del mensaje: la carpeta (con el icono colgado en el canal, centrado bajo el logo,
    /// en `axis`) y la rama; a la derecha, abrir la terminal.
    fn draw_context(&mut self, ctx: &mut Ctx, tx: f32, text_w: f32, axis: f32, y: f32, h: f32) {
        let u = ctx.fonts.cell(BODY).h;
        let isz = (u * 0.85).round();
        let icon_w = (u * 0.85).round() + (u * 0.35).round();
        let right = tx + text_w;
        let term = t(S::HomeOpenTerminal);
        let term_x = right - Self::chip_w(ctx, true, term);
        self.chip(ctx, term_x, y, h, Some(Icon::Terminal), None, term, Some(Hit::Terminal));

        let room = term_x - u * 1.5 - tx;
        let branch = self.branch.clone().map(|b| ctx.fit(&b, (room * 0.4 - icon_w).max(u), BODY));
        let bw = branch.as_deref().map_or(0.0, |b| u + Self::chip_w(ctx, true, b));
        let path = crate::pane::tilde_path(&self.cwd, &config::home_dir());
        let path = ctx.fit_tail(&path, (room - bw).max(u), BODY);
        let ix = (axis - isz / 2.0).round();
        let folder = self.chip(ctx, ix, y, h, Some(Icon::Folder), Some(tx - ix - isz), &path, Some(Hit::Folder));
        self.folder_chip = folder;
        if let Some(b) = branch {
            let x = folder.x + folder.w + (u * 0.6).round();
            self.chip(ctx, x, y, h, Some(Icon::Branch), None, &b, None);
        }
    }

    /// Debajo del mensaje: el agente y los permisos, alineados con el texto; adjuntar, dictar y
    /// la tecla ⏎ (enviar), al final de la línea.
    fn draw_controls(&mut self, ctx: &mut Ctx, tx: f32, text_w: f32, y: f32, bar_h: f32, bg: Color) {
        let theme = ctx.theme;
        let (u, s) = (ctx.fonts.cell(BODY).h, ctx.scale);
        let line = (s * 0.5).round().max(1.0);
        let right = tx + text_w;

        // ⏎: una tecla. Hundida y apagada sin nada escrito; encendida cuando hay qué enviar.
        let (kh, kw) = ((u * 1.6).round(), (u * 2.5).round());
        let key = Rect::new(right - kw, (y + (bar_h - kh) / 2.0).round(), kw, kh);
        let ready = !self.text.trim().is_empty();
        let over = self.hover == Some(Hit::Send) && self.menu.is_none();
        let radius = (kh * 0.28).round();
        let ink = if ready {
            ctx.rounded(L_TERM, key, radius, if over { theme.fg.mix(bg, 0.12) } else { theme.fg });
            bg
        } else {
            ctx.rounded(L_TERM, key, radius, bg.mix(theme.fg, if over { 0.24 } else { 0.16 }));
            // Borde de abajo más grueso: relieve de tecla.
            let inner = Rect::new(key.x + line, key.y + line, key.w - 2.0 * line, key.h - 3.0 * line);
            ctx.rounded(L_TERM, inner, radius - line, bg.mix(theme.fg, if over { 0.1 } else { 0.05 }));
            if over {
                theme.fg
            } else {
                theme.muted
            }
        };
        let px = (kh * 0.55).round();
        if let Some(g) = ctx.renderer.icon(Icon::Return, px as u32) {
            let gx = (key.x + (key.w - px) / 2.0).round();
            let gy = (key.y + (key.h - px) / 2.0 - if ready { 0.0 } else { line }).round();
            ctx.frame.glyph(L_TERM, &g, gx, gy, ink);
        }
        self.hits.push((key, Hit::Send));

        let ib = kh;
        let iy = key.y;
        let mic = Rect::new(key.x - (u * 0.5).round() - ib, iy, ib, ib);
        // Sin dictado en el sistema (`voice::AVAILABLE`), el clip ocupa el sitio del micrófono.
        let clip = if crate::voice::AVAILABLE {
            self.mic_button(ctx, mic, bg);
            Rect::new(mic.x - (u * 0.2).round() - ib, iy, ib, ib)
        } else {
            mic
        };
        self.icon_button(ctx, clip, Icon::Paperclip, Hit::Attach);
        // Escuchando, la tecla que para (como ⇥ junto al agente).
        let mut end = clip.x;
        if self.dictation.as_ref().is_some_and(|d| d.phase == VoicePhase::Listening) {
            let right = (clip.x - (u * 0.4).round()).round();
            ctx.keys(L_TERM, "esc", right, iy + ib / 2.0, bg, theme.muted);
            end = right - ctx.keys_width("esc");
        }

        // El agente (su nombre: el logo ya está en el prompt), su modelo y, al lado, los permisos.
        let ch = (u * 1.5).round();
        let cy = (y + (bar_h - ch) / 2.0).round();
        let cp = (u * 0.4).round();
        let access = t(if self.full { S::HomeFullAccess } else { S::HomeAskFirst });
        let aw = Self::chip_w(ctx, true, access);
        let tab = ctx.keys_width("⇥");
        let gap = (u * 0.5).round();
        let chip_gap = (u * 0.8).round();
        let has_model = self.agent_supports_model();
        let model_reserve = if has_model { (u * 5.0).round() } else { 0.0 };
        let room = end - u - tx - gap - tab - chip_gap - aw - model_reserve;
        let name = crate::agentstatus::agent_name(LAUNCHERS[self.agent].agent);
        let name = ctx.fit(&name, room.max(u), BODY);
        let nw = Self::chip_w(ctx, false, &name);
        // El fondo del agente abarca también su tecla: ⇥ cambia de agente.
        let chip = Rect::new(tx - cp, cy, (nw + gap + tab + 2.0 * cp).round(), ch);
        let over = self.hover_bg(ctx, chip, Hit::Agent);
        let open = self.menu == Some(Menu::Agent) && !self.menu_at_logo;
        if open {
            ctx.rounded(L_TERM, chip, (chip.h * 0.3).round(), theme.fg.alpha(0.08));
        }
        let lit = over || open;
        ctx.text(L_TERM, tx, (cy + (ch - u) / 2.0).round(), &name, theme.fg, BODY);
        let key_bg = if lit { bg.mix(theme.fg, 0.08) } else { bg };
        ctx.keys(L_TERM, "⇥", chip.x + chip.w - cp, cy + ch / 2.0, key_bg, theme.muted);
        self.agent_chip = chip;
        self.hits.push((chip, Hit::Agent));

        let mut next_x = chip.x + chip.w + chip_gap;
        if has_model {
            let chev = (u * 0.72).round();
            let cgap = (u * 0.28).round();
            let mroom = (end - u - next_x - chip_gap - aw - 2.0 * cp - cgap - chev).min(u * 14.0).max(u * 2.5);
            let label = ctx.fit(&self.current_model_label(), mroom, BODY);
            let lw = ctx.text_width_in(&label, BODY);
            let mr = Rect::new((next_x - cp).round(), cy, (2.0 * cp + lw + cgap + chev).round(), ch);
            let over = self.hover_bg(ctx, mr, Hit::Model);
            let open = self.menu == Some(Menu::Model);
            if open {
                ctx.rounded(L_TERM, mr, (mr.h * 0.3).round(), theme.fg.alpha(0.08));
            }
            let color = if over || open { theme.fg } else { theme.muted };
            ctx.text(L_TERM, mr.x + cp, (cy + (ch - u) / 2.0).round(), &label, color, BODY);
            if let Some(g) = ctx.renderer.icon(Icon::ChevronDown, chev as u32) {
                ctx.frame.glyph(L_TERM, &g, (mr.x + cp + lw + cgap).round(), (cy + (ch - chev) / 2.0).round(), color);
            }
            self.model_chip = mr;
            self.hits.push((mr, Hit::Model));
            next_x = mr.x + mr.w + chip_gap;
        }

        let ai = if self.full { Icon::ShieldOff } else { Icon::Shield };
        self.chip(ctx, next_x, cy, ch, Some(ai), None, access, Some(Hit::Access));
    }

    /// El menú abierto (agentes, modelos o carpetas), colgado de su botón: debajo si cabe, si no encima.
    fn draw_menu(&mut self, ctx: &mut Ctx, area: Rect, m: Menu, bg: Color) {
        let theme = ctx.theme;
        let (u, s) = (ctx.fonts.cell(font::UI).h, ctx.scale);
        let home = config::home_dir();
        let agent = self.current_agent();
        let selected_model = self.current_model_id().map(str::to_string);
        // (icono o logo, texto, es el elegido)
        let items: Vec<(Option<Agent>, Icon, String, bool)> = match m {
            Menu::Agent => self
                .agents
                .iter()
                .map(|&i| {
                    let a = LAUNCHERS[i].agent;
                    (Some(a), Icon::Bot, crate::agentstatus::agent_name(a), i == self.agent)
                })
                .collect(),
            Menu::Model => {
                std::iter::once((None, Icon::Bot, t(S::HomeModelDefault).to_string(), selected_model.is_none()))
                    .chain(self.current_model_list().iter().map(|opt| {
                        (None, Icon::Bot, opt.label.clone(), selected_model.as_deref() == Some(opt.id.as_str()))
                    }))
                    .collect()
            },
            Menu::Folder => self
                .projects
                .iter()
                .map(|p| (None, Icon::Folder, crate::pane::tilde_path(p, &home), *p == self.cwd))
                .chain(std::iter::once((None, Icon::Search, t(S::HomeChooseFolder).to_string(), false)))
                .collect(),
        };
        let loading_models =
            m == Menu::Model && self.current_model_list().is_empty() && self.models_loading.contains(&agent);
        let has_icon = m != Menu::Model;
        let row_h = (u * 1.75).round();
        let pad = (u * 0.35).round();
        let icon = if has_icon { (u * 0.95).round() } else { 0.0 };
        let (ip, igap) = ((u * 0.55).round(), (u * 0.5).round());
        let icon_col = if has_icon { icon + igap } else { 0.0 };
        let check = (u * 0.8).round();
        let n = items.len();
        let sep_h = (u * 0.6).round();
        let max_vis = (((area.h - 2.0 * u - 2.0 * pad - sep_h) / row_h).floor() as usize).clamp(3, 12);
        let vis = n.min(max_vis).max(1);
        self.menu_visible = vis;
        let max_scroll = n.saturating_sub(vis);
        self.menu_scroll = self.menu_scroll.min(max_scroll);
        let scroll = self.menu_scroll;
        let show_sep = match m {
            Menu::Folder => scroll + vis >= n && n > 1,
            Menu::Model => scroll == 0 && (n > 1 || loading_models),
            Menu::Agent => false,
        };
        let sep = if show_sep { sep_h } else { 0.0 };
        let loading_h = if loading_models { row_h } else { 0.0 };
        let text_max = items
            .iter()
            .map(|(_, _, l, _)| ctx.text_width_in(l, font::UI))
            .chain(loading_models.then(|| ctx.text_width_in(t(S::HomeModelsLoading), font::UI)))
            .fold(0.0, f32::max);
        let bar_room = if max_scroll > 0 { (6.0 * s).round() } else { 0.0 };
        // Hacia arriba: redondeada hacia abajo, a la etiqueta más ancha le faltaría medio píxel y
        // se recortaría.
        let w = (2.0 * pad + ip + icon_col + text_max + igap + check + ip + bar_room)
            .max(u * 9.0)
            .min(area.w - 2.0 * u)
            .ceil();
        let h = 2.0 * pad + vis as f32 * row_h + sep + loading_h;
        let anchor = match m {
            Menu::Agent if self.menu_at_logo => self.logo_rect,
            Menu::Agent => self.agent_chip,
            Menu::Model => self.model_chip,
            Menu::Folder => self.folder_chip,
        };
        let gap = (u * 0.3).round();
        let x = anchor.x.clamp(area.x + u, (area.x + area.w - u - w).max(area.x)).round();
        let y = if anchor.y + anchor.h + gap + h <= area.y + area.h {
            anchor.y + anchor.h + gap
        } else {
            (anchor.y - gap - h).max(area.y)
        };
        let r = Rect::new(x, y.round(), w, h);
        let radius = (u * 0.6).round();
        let line = (s * 0.5).round().max(1.0);
        // Sombra, borde y fondo.
        let shadow = Rect::new(r.x - line, r.y + (2.0 * s).round() - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, shadow, radius + line, Color([0.0, 0.0, 0.0, if theme.dark { 0.35 } else { 0.12 }]));
        ctx.rounded(L_TOP, r, radius, bg.mix(theme.fg, if theme.dark { 0.16 } else { 0.18 }));
        let fill = if theme.dark { bg.mix(theme.fg, 0.07) } else { bg };
        ctx.rounded(L_TOP, Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line), radius - line, fill);
        self.hits.push((r, Hit::Menu));

        let mut ry = r.y + pad;
        let end = (scroll + vis).min(n);
        for (i, (agent, ic, label, chosen)) in items.into_iter().enumerate().skip(scroll).take(end - scroll) {
            let draw_sep_before =
                (m == Menu::Folder && i + 1 == n && n > 1) || (m == Menu::Model && scroll == 0 && i == 1);
            if draw_sep_before {
                ctx.frame.rect(
                    L_TOP,
                    r.x + pad + ip,
                    (ry + sep_h / 2.0).round(),
                    r.w - 2.0 * (pad + ip) - bar_room,
                    line,
                    theme.border,
                );
                ry += sep_h;
            }
            let row = Rect::new(r.x + pad, ry, r.w - 2.0 * pad - bar_room, row_h);
            let hot = self.hover == Some(Hit::Item(i))
                || (self.hover.is_none_or(|h| !matches!(h, Hit::Item(_))) && self.menu_sel == i);
            if hot {
                ctx.rounded(L_TOP, row, (u * 0.4).round(), theme.fg.alpha(0.09));
            }
            let ix = row.x + ip;
            if has_icon {
                let iy = (ry + (row_h - icon) / 2.0).round();
                match agent.map(|a| ctx.renderer.logo(a, icon as u32)) {
                    Some((ink, own)) => {
                        if let Some(g) = ink {
                            ctx.frame.glyph(L_TOP, &g, ix, iy, theme.fg);
                        }
                        if let Some(g) = own {
                            ctx.frame.glyph(L_TOP, &g, ix, iy, theme.fg);
                        }
                    },
                    None => {
                        let px = (icon * 0.85).round();
                        if let Some(g) = ctx.renderer.icon(ic, px as u32) {
                            let o = ((icon - px) / 2.0).round();
                            ctx.frame.glyph(L_TOP, &g, ix + o, iy + o, theme.muted);
                        }
                    },
                }
            }
            let tx = ix + icon_col;
            let room = row.x + row.w - ip - check - igap - tx;
            // Las rutas se recortan por delante (lo que importa es el final); «Elegir carpeta…», no.
            let label = if m == Menu::Folder && i + 1 < n {
                ctx.fit_tail(&label, room, font::UI)
            } else {
                ctx.fit(&label, room, font::UI)
            };
            ctx.text(L_TOP, tx, (ry + (row_h - u) / 2.0).round(), &label, theme.fg, font::UI);
            if chosen {
                if let Some(g) = ctx.renderer.icon(Icon::Check, check as u32) {
                    ctx.frame.glyph(
                        L_TOP,
                        &g,
                        row.x + row.w - ip - check,
                        (ry + (row_h - check) / 2.0).round(),
                        theme.fg,
                    );
                }
            }
            self.hits.push((row, Hit::Item(i)));
            ry += row_h;
        }
        if loading_models {
            ctx.frame.rect(
                L_TOP,
                r.x + pad + ip,
                (ry + sep_h / 2.0).round(),
                r.w - 2.0 * (pad + ip),
                line,
                theme.border,
            );
            ry += sep_h;
            let room = r.w - 2.0 * (pad + ip);
            let msg = ctx.fit(t(S::HomeModelsLoading), room, font::UI);
            ctx.text(L_TOP, r.x + pad + ip, (ry + (row_h - u) / 2.0).round(), &msg, theme.muted, font::UI);
        }
        if max_scroll > 0 {
            let track_y = r.y + pad;
            let track_h = r.h - 2.0 * pad;
            let bw = (3.0 * s).round().max(2.0);
            let thumb_h = (track_h * (vis as f32 / n as f32)).max(16.0 * s).min(track_h);
            let ty = (track_y + (track_h - thumb_h) * (scroll as f32 / max_scroll as f32)).round();
            let bx = (r.x + r.w - pad - bw).round();
            ctx.rounded(L_TOP, Rect::new(bx, ty, bw, thumb_h.round()), bw / 2.0, theme.fg.alpha(0.28));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_folders_are_most_recent_first() {
        // En Windows las absolutas llevan unidad.
        let path = |s: &str| PathBuf::from(format!("{}{s}", if cfg!(windows) { "C:" } else { "" }));
        let (a, b, c) = (path("/a"), path("/b"), path("/c"));
        let mut list = parse_recent(&format!("{}\n{}\nrelativa\n\n{}\n", a.display(), b.display(), c.display()));
        assert_eq!(list, [a.clone(), b.clone(), c.clone()]);
        push_recent(&mut list, &c);
        assert_eq!(list, [c, a, b]);
        for i in 0..20 {
            push_recent(&mut list, &path(&format!("/n{i}")));
        }
        assert_eq!(list.len(), RECENT_MAX);
        assert_eq!(list[0], path("/n19"));
    }

    #[test]
    fn commands() {
        let claude = &LAUNCHERS[0];
        assert_eq!(claude.command("", false, None, "bash"), "claude");
        assert_eq!(claude.command("fix it", true, None, "bash"), "claude --dangerously-skip-permissions 'fix it'");
        assert_eq!(
            claude.command("fix it", true, Some("opus"), "bash"),
            "claude --dangerously-skip-permissions --model 'opus' 'fix it'"
        );
        assert_eq!(claude.command("it's", false, None, "bash"), "claude 'it'\\''s'");
        let gemini = LAUNCHERS.iter().find(|l| l.agent == Agent::Gemini).unwrap();
        assert_eq!(gemini.command("hola", false, None, "bash"), "gemini -i 'hola'");
        let junie = LAUNCHERS.iter().find(|l| l.agent == Agent::Junie).unwrap();
        assert_eq!(
            junie.command("hola", false, Some("claude-opus-5-5"), "bash"),
            "junie --model='claude-opus-5-5' --prompt 'hola'"
        );
        let opencode = LAUNCHERS.iter().find(|l| l.agent == Agent::OpenCode).unwrap();
        assert_eq!(opencode.command("hola", false, Some("ignored"), "bash"), "opencode --prompt 'hola'");
    }

    #[test]
    #[cfg(windows)]
    fn launcher_keeps_prompt_text_out_of_shell_syntax() {
        let claude = LAUNCHERS.iter().find(|l| l.agent == Agent::Claude).unwrap();
        assert_eq!(claude.command("it's $env:TEMP", false, None, "pwsh"), "claude 'it''s $env:TEMP'");
        assert_eq!(claude.command("one & two", false, None, "cmd"), "claude \"one & two\"");
        let cmd = claude.command("x\"& echo %PATH%\nhi", false, None, "cmd");
        assert!(cmd.contains("FromBase64String") && !cmd.contains("%PATH%") && !cmd.contains('\n'));
    }

    #[test]
    fn dictation_goes_where_the_cursor_was() {
        let mut h = Home::new(PathBuf::from("/"));
        h.insert("arregla el bug");
        h.cursor = "arregla".len();
        h.voice_begin(Arc::new(AtomicU32::new(0)));
        // Cada resultado sustituye al anterior, con espacios a los lados.
        h.voice_text("del");
        assert_eq!(h.text, "arregla del el bug");
        h.voice_text("de verdad");
        assert_eq!(h.text, "arregla de verdad el bug");
        assert_eq!(h.cursor, "arregla de verdad".len());
        assert_eq!(h.dictated().map(|(a, b)| &h.text[a..b]), Some("de verdad"));
        h.voice_end();
        assert_eq!(h.dictated(), None);

        // Con todo seleccionado, lo dictado lo sustituye; sin nada oído, no queda nada.
        h.all = true;
        h.voice_begin(Arc::new(AtomicU32::new(0)));
        assert_eq!(h.text, "");
        h.voice_text("Hola.");
        h.voice_text("");
        assert_eq!((h.text.as_str(), h.cursor), ("", 0));
    }

    #[test]
    fn multiline_prompt_stays_on_one_line() {
        assert_eq!(quote("a\nb's\\", "zsh"), "$'a\\nb\\'s\\\\'");
        assert!(!quote("uno\ndos", "zsh").contains('\n'));
        assert_eq!(quote("a\nb's\\\t", "fish"), r"'a'\n'b'\''s'\\''\t''");
    }

    /// Lo que recibe el agente es lo escrito, también con una barra al final o una orden dentro.
    #[test]
    #[cfg(unix)]
    fn shells_read_the_prompt_back_exactly() {
        let prompts =
            [r"C:\temp\", r"a\' ; echo no", "it's \\\\ ok", "uno\n\tdos\\\n'tres' $(id)", "$HOME `id` !! *", ""];
        for shell in ["sh", "bash", "zsh", "fish"] {
            for prompt in prompts {
                // `dash` no tiene `$'…'`, y de `sh` no se sabe cuál es.
                if shell == "sh" && prompt.contains('\n') {
                    continue;
                }
                let cmd = format!("printf %s {}", quote(prompt, shell));
                let Ok(out) = std::process::Command::new(shell).args(["-c", &cmd]).output() else { continue };
                assert_eq!(String::from_utf8_lossy(&out.stdout), prompt, "{shell}: {cmd}");
            }
        }
    }

    #[test]
    fn words() {
        let s = "hola  qué tal";
        assert_eq!(word_left(s, s.len()), 11);
        assert_eq!(word_left(s, 11), 6);
        assert_eq!(word_right(s, 0), 4);
        assert_eq!(word_right(s, 4), 10);
        // «é» ocupa dos bytes (8 y 9).
        assert_eq!(prev_char(s, 10), 8);
        assert_eq!(next_char(s, 8), 10);
    }

    #[test]
    fn line_of_soft_and_hard_breaks() {
        // «ab cd» partido tras el espacio y luego un salto de línea.
        let lines = [(0, 3), (3, 5), (6, 8)];
        assert_eq!(line_of(&lines, 2), 0);
        assert_eq!(line_of(&lines, 3), 1);
        assert_eq!(line_of(&lines, 5), 1);
        assert_eq!(line_of(&lines, 6), 2);
    }
}
