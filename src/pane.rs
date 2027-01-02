//! Un panel = un PTY con su shell + el estado del terminal (alacritty_terminal).

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Osc52, TermMode};
#[cfg(unix)]
use alacritty_terminal::tty::{self, Pty};
#[cfg(windows)]
pub mod windows;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor, StdSyncHandler};
use alacritty_terminal::Term;
#[cfg(windows)]
use windows::Pty;
#[cfg(windows)]
pub use windows::{default_shell, process_cwd};
use winit::event_loop::EventLoopProxy;

use crate::agents::{self, Agent};
use crate::config;
use crate::guard;
use crate::scanner::{ProgramState, ScanEvent, Scanner, STATUS_REPLY};

mod codex;
mod outbox;

use outbox::{Mailbox, PtyInput};

/// Respuesta a XTVERSION (`CSI > q`): nombre y versión del terminal. Claude Code solo pregunta si
/// hay actualizaciones sincronizadas (DECRQM 2026) cuando el terminal se ha presentado así.
const VERSION_REPLY: &[u8] = concat!("\x1bP>|midterm ", env!("MIDTERM_VERSION"), "\x1b\\").as_bytes();

#[cfg(unix)]
const ZSHENV: &str = include_str!("../assets/shell/zsh/.zshenv");
#[cfg(unix)]
const ZSH_INTEGRATION: &str = include_str!("../assets/shell/midterm.zsh");
const BASH_INTEGRATION: &str = include_str!("../assets/shell/midterm.bash");
const MAX_BLOCKS: usize = 2000;

/// Filas que ocupa el primer prompt propio encima del cursor: la de los chips y la vacía de
/// debajo (ver `_midterm_build_prompt` en `midterm.zsh`). La vacía de encima de los chips no
/// cuenta: arriba del todo la quita `trim_top_blank_rows`.
pub const PROMPT_ROWS: usize = 2;
/// Duración del fundido con que aparecen los chips del primer prompt de un panel.
const PROMPT_FADE_MS: u64 = 120;
/// Paso entre frames durante ese fundido.
const PROMPT_FADE_FRAME_MS: u64 = 16;
/// La barra de desplazamiento sale al desplazarse, se queda este rato quieta…
const SCROLLBAR_HOLD_MS: u64 = 700;
/// …y luego se desvanece en este otro.
const SCROLLBAR_FADE_MS: u64 = 220;

pub enum UserEvent {
    /// Hay contenido nuevo en el panel.
    Wakeup(usize),
    /// La shell del panel ha terminado.
    Exited(usize),
    /// Eventos del emulador que necesitan al hilo principal. Va el buzón y no los eventos: hasta que
    /// se vacía no se manda otro aviso.
    Term(usize, Arc<Mailbox>),
    /// Nuevo prompt (integración con la shell).
    Prompt(usize),
    /// Un comando ha terminado (o un turno de Claude Code).
    CommandDone {
        pane: usize,
        exit: Option<i32>,
        secs: f32,
    },
    /// Ha cambiado la actividad de un panel (el indicador de su pestaña).
    Activity,
    /// Cambios de git cargados para el panel de cambios.
    Diff(Box<crate::diff::DiffSet>),
    /// Se ha aceptado o descartado un fragmento (qué decir) o no se ha podido (por qué).
    HunkApplied(u64, Result<String, String>),
    /// Las ramas que no llegaron a tiempo para abrir el menú `id` con ellas.
    Branches {
        pane: usize,
        id: u64,
        list: Result<Vec<crate::branches::Branch>, String>,
    },
    /// Ficheros del proyecto leídos para la barra lateral (ver `crate::filetree`).
    Files(Box<crate::filetree::Loaded>),
    Analysis(u64, u64, Box<crate::analysis::Report>),
    Source(u64, Result<crate::source::Source, String>),
    /// Vista previa de un fichero leída en otro hilo.
    Peek(Box<crate::peek::Loaded>),
    /// Puertos en escucha leídos en otro hilo (panel de puertos).
    Ports(Vec<crate::ports::Port>),
    AgentAccounts(crate::usage::Update),
    /// Procesos leídos en otro hilo (panel de procesos).
    Procs(Box<crate::procs::Snapshot>),
    /// Se ha pulsado el aviso de macOS de un agente: hay que ir a su panel.
    FocusPane(usize),
    /// El agente del panel (OSC 7501) ha pasado a esperar al usuario: un permiso, una pregunta…
    AgentWaiting(usize),
    /// El agente del panel ha terminado un turno.
    AgentDone {
        pane: usize,
        ok: bool,
        secs: f32,
    },
    /// Ficheros (o una carpeta) elegidos en el diálogo de macOS desde la pantalla de inicio.
    /// `pane`: su pantalla de inicio; sin ella, se abre una sesión nueva en la carpeta.
    Picked {
        pane: Option<usize>,
        folder: bool,
        paths: Vec<std::path::PathBuf>,
    },
    /// Algo ha pasado en el navegador del panel (ver `crate::web`).
    Web(usize, crate::web::Event),
    /// Captura recortada y contexto de «Apunta y pide» listos para inyectar en el agente.
    WebPickReady {
        pane: usize,
        prompt: String,
    },
    /// Puertos de los procesos que han lanzado los paneles (para abrir sus servidores solos).
    WebPorts(Vec<crate::ports::Port>),
    /// Algo del dictado por voz de la sesión `u64` (ver `crate::voice`).
    #[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
    Voice(u64, crate::voice::Event),
    /// Un agente llama a una herramienta de midterm (ver `crate::mcp`).
    Mcp(Box<crate::mcp::Call>),
    /// midterm se ha registrado como servidor MCP en estos agentes (ver `crate::mcpsetup`).
    McpConnected(Vec<crate::agents::Agent>),
    /// Agentes que han subido de versión, con sus novedades (ver `crate::updates`).
    AgentsUpdated(Vec<crate::updates::Updated>),
    /// Actualizaciones de Midterm (ver `crate::appupdate`).
    AppUpdate(crate::appupdate::Event),
    /// Uso de los agentes leído en otro hilo (ver `crate::stats`).
    Stats(Box<crate::stats::Data>),
    /// Uso de los últimos 7 días para ordenar las terminales de la barra lateral.
    SidebarUsage(crate::stats::WeekUsage),
    /// Modelos disponibles de un agente leídos en segundo plano (ver `crate::models`).
    HomeModels(crate::agents::Agent, Vec<crate::models::ModelOption>),
    /// Título resumido de una conversación de Antigravity leído en segundo plano (ver `crate::goal`).
    AgentTopic(usize, String, Option<String>),
    /// Elemento pulsado en la barra de menús de macOS (ver `crate::menu`).
    #[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
    Menu(crate::menu::MenuAction),
    /// Algo del control remoto desde el móvil (ver `crate::remote`).
    Remote(Box<crate::remote::Pending>),
}

#[derive(Clone)]
pub struct EventProxy {
    pane: usize,
    proxy: EventLoopProxy<UserEvent>,
    tx: PtyInput,
    mailbox: Arc<Mailbox>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            // Respuestas del terminal (DA, posición del cursor...) vuelven directas al PTY.
            Event::PtyWrite(s) => self.tx.reply(s),
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {},
            other => {
                if self.mailbox.push(other) {
                    let _ = self.proxy.send_event(UserEvent::Term(self.pane, self.mailbox.clone()));
                }
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dims {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub id: u64,
    pub command: Option<String>,
    /// `command` es la orden que se ejecutó, tal cual (ver `ScanEvent::CommandStart`). Si no, sirve para
    /// enseñarla pero no para repetirla.
    pub exact: bool,
    pub started: Option<Instant>,
    pub finished: Option<Instant>,
    pub exit: Option<i32>,
    /// Empezaba por espacio: no se ofrece en el menú de historial ni se guarda con la sesión.
    pub private: bool,
    /// Viene de la sesión anterior (ver `restore::block_info`).
    pub restored: bool,
    /// Lo lanzó la pantalla de inicio: su prompt y su orden se borraron al empezar, así que
    /// no tiene marca y lo que hay en el terminal es todo suyo.
    pub bare: bool,
}

impl BlockInfo {
    pub fn duration(&self) -> Option<Duration> {
        Some(self.finished?.duration_since(self.started?))
    }
    pub fn running(&self) -> bool {
        self.started.is_some() && self.finished.is_none()
    }
}

/// Lo que hace el panel, para el indicador de la pestaña. El orden es la prioridad al juntar
/// varios paneles: lo que espera al usuario manda sobre lo que trabaja.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    #[default]
    Idle,
    Busy,
    /// Un agente espera al usuario (un permiso, una pregunta…).
    Waiting,
}

impl Activity {
    fn from_u8(v: u8) -> Activity {
        match v {
            1 => Activity::Busy,
            2 => Activity::Waiting,
            _ => Activity::Idle,
        }
    }
}

/// Si el programa cuenta su estado (Claude Code), manda eso; si no, una barra de progreso o un
/// comando en marcha. Los programas a pantalla completa (vim, htop, less…) esperan al usuario,
/// así que no cuentan como trabajo.
fn activity_of(program: &[(String, ProgramState)], progress: bool, running: bool, alt_screen: bool) -> Activity {
    if !program.is_empty() {
        let any = |st| program.iter().any(|(_, s)| *s == st);
        return if any(ProgramState::Blocked) {
            Activity::Waiting
        } else if any(ProgramState::Working) {
            Activity::Busy
        } else {
            Activity::Idle
        };
    }
    if progress || (running && !alt_screen) {
        Activity::Busy
    } else {
        Activity::Idle
    }
}

pub struct Shared {
    pub term: Term<EventProxy>,
    pub blocks: VecDeque<BlockInfo>,
    /// La shell está mostrando el prompt (entre 133;A y 133;C).
    pub at_prompt: bool,
    /// Hemos recibido marcas de integración alguna vez.
    pub integration: bool,
    /// Dónde empieza lo que escribe el usuario (133;B), relativo a la primera fila del prompt:
    /// (filas, columna). Ver `history::typed_text`.
    pub input_at: Option<(i32, usize)>,
    /// Estado que publica el programa en primer plano (OSC 7501), por tarea: "" es la principal.
    pub program: Vec<(String, ProgramState)>,
    /// Desde cuándo trabaja la tarea principal (para la duración del turno).
    pub program_since: Option<Instant>,
    /// Cuánto duró el último turno terminado de la tarea principal (si lo vimos empezar).
    pub program_turn: Option<Duration>,
    /// Hay una barra de progreso en marcha (OSC 9;4).
    pub progress: bool,
    /// Lo que cuenta el programa de sí mismo (OSC 7501), para el panel de agentes: quién es,
    /// qué hace la tarea principal, qué espera y desde cuándo está en su estado actual.
    pub program_app: Option<String>,
    pub program_msg: Option<String>,
    pub program_kind: Option<String>,
    pub program_changed: Option<Instant>,
    /// Última vez que el programa escribió algo (para saber si un agente que no cuenta su
    /// estado está trabajando).
    pub last_output: Option<Instant>,
    /// Panel recién abierto que espera el prompt propio: mientras la pantalla siga vacía, el
    /// cursor se dibuja ya donde lo dejará el prompt, así su llegada no empuja nada.
    pub reserve_prompt: bool,
    /// Hasta dónde se sabe que no hay marcas de bloque (ver `blocks::AboveHint`).
    pub above_hint: crate::blocks::HintCell,
    /// Bloque del aviso «Sesión recuperada», si el panel vuelve de la sesión anterior.
    pub restored_banner: Option<u64>,
    /// La pantalla de inicio ha lanzado un agente en esta shell (desde cuándo): hasta que
    /// empiece no se pinta el terminal y al empezar se borra lo que escribió la shell (el
    /// prompt y la orden), así solo se ve el agente. Ver `veiled`.
    pub veil: Option<Instant>,
    /// El panel tiene el foco: su ventana lo tiene y es el panel enfocado de la pestaña activa
    /// (ver `Pane::set_focus`).
    pub focused: bool,
}

/// Lo más que se tapa el panel esperando a que empiece el agente (la shell puede tardar en
/// estar lista, ver `PROMPT_WAIT` en `app/homeglue.rs`); luego se enseña lo que haya.
const VEIL_MAX: Duration = Duration::from_secs(6);

impl Shared {
    /// El panel no se pinta: espera a que empiece el agente lanzado desde la pantalla de inicio.
    pub fn veiled(&self) -> bool {
        self.veil.is_some_and(|t| t.elapsed() < VEIL_MAX)
    }

    pub fn block(&self, id: u64) -> Option<&BlockInfo> {
        let i = self.blocks.binary_search_by_key(&id, |b| b.id).ok()?;
        self.blocks.get(i)
    }

    fn block_mut(&mut self, id: u64) -> &mut BlockInfo {
        match self.blocks.binary_search_by_key(&id, |b| b.id) {
            Ok(i) => &mut self.blocks[i],
            Err(i) => {
                let b = BlockInfo {
                    id,
                    command: None,
                    exact: false,
                    started: None,
                    finished: None,
                    exit: None,
                    private: false,
                    restored: false,
                    bare: false,
                };
                self.blocks.insert(i, b);
                &mut self.blocks[i]
            },
        }
    }

    /// La shell espera una orden: lo que se escriba (y su Enter) lo lee ella. Con algo en marcha
    /// (un `ssh`, un editor, un REPL) lo leería ese programa.
    pub fn ready(&self) -> bool {
        self.integration && self.at_prompt && !self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Último bloque terminado (el "último comando").
    pub fn last_finished(&self) -> Option<&BlockInfo> {
        self.blocks.iter().rev().find(|b| b.finished.is_some())
    }

    /// Comando en ejecución, si lo hay.
    pub fn running(&self) -> Option<&BlockInfo> {
        self.blocks.back().filter(|b| b.running())
    }

    pub fn activity(&self) -> Activity {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        activity_of(&self.program, self.progress, self.running().is_some(), alt)
    }

    /// El programa que contaba su estado ha terminado: se olvida lo que dijo.
    fn forget_program(&mut self) {
        self.program.clear();
        self.program_since = None;
        self.program_turn = None;
        self.progress = false;
        self.program_app = None;
        self.program_msg = None;
        self.program_kind = None;
        self.program_changed = None;
    }

    /// Alguna tarea espera al usuario.
    fn blocked(&self) -> bool {
        self.program.iter().any(|(_, s)| *s == ProgramState::Blocked)
    }

    /// Guarda el estado de una tarea. Devuelve `Some((ok, segundos))` si la principal acaba de
    /// terminar un turno.
    fn set_status(&mut self, task: String, state: ProgramState) -> Option<(bool, f32)> {
        let mut finished = None;
        if task.is_empty() {
            let prev = self.program.iter().find(|(t, _)| t.is_empty()).map(|(_, s)| *s);
            if prev != Some(state) {
                self.program_changed = Some(Instant::now());
            }
            if state == ProgramState::Working && prev != Some(ProgramState::Working) {
                self.program_since = Some(Instant::now());
                self.program_turn = None;
            } else if state != ProgramState::Working {
                // Solo si lo vimos trabajar: al reanudar una sesión ya llega como `done`.
                if let Some(since) = self.program_since.take() {
                    if matches!(state, ProgramState::Done | ProgramState::Error) {
                        let turn = since.elapsed();
                        self.program_turn = Some(turn);
                        finished = Some((state == ProgramState::Done, turn.as_secs_f32()));
                    }
                }
            }
        }
        match self.program.iter_mut().find(|(t, _)| *t == task) {
            Some(entry) => entry.1 = state,
            None => {
                // Con tope: cualquier salida puede mandar `7501` con ids nuevos sin fin, y la lista
                // se recorre en cada evento (con el candado puesto) y en cada frame.
                if self.program.len() >= MAX_TASKS {
                    if let Some(i) = self.program.iter().position(|(t, _)| !t.is_empty()) {
                        self.program.remove(i);
                    }
                }
                self.program.push((task, state));
            },
        }
        finished
    }
}

/// Integración activa, comando en marcha (bloque y texto) y nombre que da el programa de sí
/// mismo: lo que `Pane::label_meta` lee de `Shared`.
pub type LabelMeta = (bool, Option<(u64, Option<String>)>, Option<String>);

pub struct SpawnOptions {
    pub cwd: Option<PathBuf>,
    pub shell: Option<String>,
    pub integration: bool,
    /// Prompt propio de midterm (solo con la integración de zsh).
    #[cfg(unix)]
    pub prompt: bool,
    /// Sugerencias del historial mientras escribes (solo con la integración de zsh).
    #[cfg(unix)]
    pub autosuggest: bool,
    pub scrollback: usize,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    /// Tema oscuro activo al abrir el panel (el resaltado de zsh elige su verde con esto).
    #[cfg(unix)]
    pub dark: bool,
    /// Lo que había en el terminal de la sesión anterior (ver `restore`).
    pub restore: Option<crate::restore::Restored>,
}

pub struct Pane {
    pub shared: Arc<FairMutex<Shared>>,
    tx: PtyInput,
    /// Se suelta en otro hilo (ver `Drop for Pane`): hasta entonces siempre está.
    pty: Option<Pty>,
    pub dirty: Arc<AtomicBool>,
    /// `Activity` del panel; la escribe el hilo lector.
    activity: Arc<AtomicU8>,
    /// El programa cuenta su estado (`Shared::program` no está vacío); la escribe el hilo lector.
    reports: Arc<AtomicBool>,
    /// Cambia cuando la shell o el programa cuentan algo (prompt, comando, estado): hasta
    /// entonces vale lo último que se leyó para la etiqueta (ver `label_meta`).
    meta_stamp: Arc<AtomicU64>,
    meta: std::cell::RefCell<Option<(u64, LabelMeta)>>,
    pub dims: Dims,
    /// Título que ha puesto el programa (OSC 0/2), ya sin su indicador animado (`clean_title`).
    pub title: Option<String>,
    /// Bloque que estaba en marcha cuando se puso `title`: si sigue en marcha, el título es del
    /// programa (Claude Code pone el tema de la sesión) y dice más que el comando.
    pub title_block: Option<u64>,
    /// Nombre de la carpeta actual («midterm», «~» en la home), para el panel de agentes.
    pub cwd_label: String,
    /// Ruta de la carpeta actual con la home abreviada («~/Dev/midterm»), para la pestaña.
    pub cwd_path: String,
    pub selected_block: Option<u64>,
    pub scroll_accum: f64,
    pub shell_name: String,
    #[cfg(windows)]
    pub profile: Option<String>,
    /// Agente que tiene el terminal (Claude Code, Codex…), para el logo de la pestaña.
    pub agent: Option<Agent>,
    probe: Option<Probe>,
    /// Objetivo (`/goal`) de Claude Code, que entonces no resume el tema en el título.
    pub goal: crate::goal::GoalWatch,
    /// Terminó un comando mientras el panel estaba plegado: `true` si fue bien.
    pub done_folded: Option<bool>,
    /// La shell pinta el prompt propio de midterm (zsh con la integración).
    own_prompt: bool,
    /// Cuándo llegó el primer prompt, para el fundido de sus chips.
    prompt_since: Option<Instant>,
    /// Último desplazamiento por el historial, para mostrar la barra un momento.
    scrolled_at: Option<Instant>,
}

/// Lo que tarda el Enter de `deliver_prompt` tras el texto pegado.
const PASTE_SETTLE: Duration = Duration::from_millis(35);

/// Escribe un mensaje y su Enter (ver `Pane::send_prompt`). Mientras el agente espera un permiso
/// no se escribe: Codex no mira el texto pegado y toma ese Enter como «sí», así que un «no lo
/// hagas» aprobaría la orden. `blocked` se consulta justo antes de cada escritura, también antes
/// del Enter: si la petición sale entre medias, el texto se queda en el campo del agente, sin enviar.
fn deliver_prompt(
    text: &str,
    bracketed: bool,
    send: impl Fn(Vec<u8>) -> bool + Send + 'static,
    blocked: impl Fn() -> bool + Send + 'static,
) -> bool {
    let text = crate::input::plain_text(text);
    if text.is_empty() {
        return true;
    }
    if blocked() {
        return false;
    }
    if !bracketed {
        return send(format!("{text}\r").into_bytes());
    }
    let sent = send(format!("\x1b[200~{text}\x1b[201~").into_bytes());
    std::thread::spawn(move || {
        std::thread::sleep(PASTE_SETTLE);
        if !blocked() {
            send(vec![b'\r']);
        }
    });
    sent
}

/// Tareas de un programa (`OSC 7501` con `id=`) que se siguen a la vez; las más antiguas se olvidan.
const MAX_TASKS: usize = 64;

/// Lo que tiene la shell para acabar tras el SIGHUP (historial, `zshexit`…) antes del SIGKILL.
pub const HANGUP_GRACE: Duration = Duration::from_secs(3);

#[cfg(unix)]
impl Drop for Pane {
    /// Soltar el PTY de alacritty manda SIGHUP a la shell y espera a que acabe. En el hilo
    /// principal, una shell lenta en salir congelaba la app al cerrar la pestaña, y una que no
    /// muere con SIGHUP (`trap '' HUP`) la dejaba viva y sin ventanas tras ⌘Q (winit las cierra
    /// antes de llamar a `exiting`). El SIGHUP sale ya; la espera va en otro hilo, que pasado
    /// `HANGUP_GRACE` la mata. Al salir de la app no se espera aquí: ver `os::close_leftovers`.
    fn drop(&mut self) {
        let Some(pty) = self.pty.take() else { return };
        // La shell es hija nuestra y no se ha recogido (solo la recoge `pty`): el pid es suyo.
        let pid = rustix::process::Pid::from_child(pty.child());
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::HUP);
        let close = move || {
            let until = Instant::now() + HANGUP_GRACE;
            while !exited(pid) {
                if Instant::now() >= until {
                    // Muerta y sin recoger, el pid sigue siendo suyo.
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Repite el SIGHUP y la recoge: ya ha acabado (o acaba de recibir SIGKILL).
            drop(pty);
        };
        // Si no se puede crear el hilo, el cierre (con su espera) va en este.
        let _ = std::thread::Builder::new().name("pty-close".into()).stack_size(64 * 1024).spawn(close);
    }
}

/// ¿Ha acabado el proceso hijo `pid`? Sin recogerlo (`WNOWAIT`): lo recoge `Pty` al soltarlo.
#[cfg(unix)]
fn exited(pid: rustix::process::Pid) -> bool {
    use rustix::process::{waitid, WaitId, WaitIdOptions};
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    // Con error (ya recogido, no es hijo) tampoco hay nada que esperar.
    !matches!(waitid(WaitId::Pid(pid), options), Ok(None))
}

/// Grupo de procesos en primer plano visto por última vez (ver `Pane::refresh_agent`).
struct Probe {
    pgid: i32,
    since: Instant,
    last: Instant,
}

const AGENT_RETRY_FOR: Duration = Duration::from_secs(10);
const AGENT_RETRY_EVERY: Duration = Duration::from_millis(500);

/// `blink`: el cursor parpadea salvo que el programa pida uno fijo (DECSCUSR o `CSI ?12l`).
pub fn term_config(scrollback: usize, cursor: CursorShape, blink: bool) -> TermConfig {
    TermConfig {
        scrolling_history: scrollback,
        default_cursor_style: CursorStyle { shape: cursor, blinking: blink },
        // Alacritty solo emite la petición. La App comprueba el permiso antes de leer o responder.
        osc52: Osc52::CopyPaste,
        ..Default::default()
    }
}

fn pane_term<T: EventListener>(config: TermConfig, dims: &Dims, listener: T, screen: &[u8]) -> Term<T> {
    if screen.is_empty() {
        return Term::new(config, dims, listener);
    }
    // Restaurar la pantalla nunca debe copiar ni pedir datos del portapapeles.
    let replay = TermConfig { osc52: Osc52::Disabled, ..config.clone() };
    let mut term = Term::new(replay, dims, listener);
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    guard::advance(&mut parser, &mut term, screen);
    term.set_options(config);
    term
}

impl Pane {
    pub fn spawn(
        id: usize,
        opts: SpawnOptions,
        dims: Dims,
        cell: (f32, f32),
        proxy: EventLoopProxy<UserEvent>,
    ) -> std::io::Result<Pane> {
        let (tx, queue) = PtyInput::new();
        let listener = EventProxy { pane: id, proxy: proxy.clone(), tx: tx.clone(), mailbox: Default::default() };
        // Lo de la sesión anterior se pinta antes de que arranque la shell: su prompt sale debajo.
        // Los bloques nuevos siguen la numeración de los que vuelven (sus marcas están en el texto).
        let screen = opts.restore.as_ref().map(|r| r.screen.as_slice()).unwrap_or_default();
        let term = pane_term(term_config(opts.scrollback, opts.cursor, opts.cursor_blink), &dims, listener, screen);
        let mut blocks = VecDeque::new();
        let mut first_block = 1;
        let restored = !screen.is_empty();
        if let Some(r) = &opts.restore {
            let now = Instant::now();
            blocks = r.blocks.iter().map(|b| crate::restore::block_info(b, now)).collect();
            first_block = blocks.iter().map(|b: &BlockInfo| b.id + 1).max().unwrap_or(1);
        }
        let shared = Arc::new(FairMutex::new(Shared {
            term,
            blocks,
            at_prompt: false,
            integration: false,
            input_at: None,
            program: Vec::new(),
            program_since: None,
            program_turn: None,
            progress: false,
            program_app: None,
            program_msg: None,
            program_kind: None,
            program_changed: None,
            last_output: None,
            reserve_prompt: false,
            above_hint: Default::default(),
            restored_banner: opts.restore.as_ref().and_then(|r| r.banner),
            veil: None,
            focused: false,
        }));

        let shell = opts.shell.clone().unwrap_or_else(default_shell);
        #[cfg(unix)]
        let shell_name = shell.rsplit('/').next().unwrap_or("sh").to_string();

        #[cfg(windows)]
        let own_prompt = false;
        #[cfg(unix)]
        let mut own_prompt = false;
        let mut env = HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "midterm".into());
        env.insert("TERM_PROGRAM_VERSION".into(), env!("MIDTERM_VERSION").into());
        // Claude Code solo usa la salida sincronizada (2026) y el scroll por regiones (DECSTBM) en
        // los terminales que conoce por `TERM_PROGRAM`, y DECSTBM lo decide al arrancar, solo por
        // el entorno. Aquí funcionan los dos (el motor es el de Alacritty, que sí está en su lista).
        // Es una variable interna suya: si cambia, la respuesta a XTVERSION sigue dando la 2026.
        env.insert("CLAUDE_CODE_FORCE_SYNC_OUTPUT".into(), "1".into());
        // Los programas con supports-hyperlinks (Claude Code entre ellos) solo mandan enlaces OSC 8
        // a los terminales que conocen; sin esto, Claude Code pinta los enlaces markdown como
        // «texto (url)» y no enlaza `#123` ni `[Image #1]`. Si el usuario ya la ha puesto, manda él.
        if std::env::var_os("FORCE_HYPERLINK").is_none() {
            env.insert("FORCE_HYPERLINK".into(), "1".into());
        }
        // Las herramientas de midterm para los agentes (`midterm mcp` se conecta aquí).
        if let Some(sock) = crate::mcp::socket_path() {
            env.insert(crate::mcp::ENV.into(), sock.to_string_lossy().into_owned());
        }
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            env.insert("LANG".into(), default_lang().to_string());
        }
        // La clave con la que la integración firma la orden de cada bloque
        // (`133;C;k=…;cmdline_url=…`): sin ella, cualquier salida (`cat`, `git log`, una máquina por ssh) podría colar una orden en
        // el historial de ↑ y en «Repetir la última». Va siempre, también para quien carga la
        // integración a mano; el script la guarda en una variable sin exportar y la quita.
        let mark_key = mark_key();
        env.insert("MIDTERM_KEY".into(), mark_key.clone());
        let cwd = opts.cwd.filter(|p| p.is_dir()).or_else(|| Some(config::home_dir()));
        #[cfg(unix)]
        let (pty, reader, writer) = {
            let mut args = vec!["-l".to_string()];
            if opts.integration && shell_name == "bash" && bash_is_modern(&shell) {
                if let Some(script) = shell_integration_files().map(|f| f.bash) {
                    args = bash_integration(&script, opts.restore.as_ref().and_then(|r| r.run.as_deref()), &mut env);
                }
            }
            if opts.integration && shell_name == "zsh" {
                if let Some(ShellFiles { zdotdir, zsh: script, .. }) = shell_integration_files() {
                    if let Some(orig) = std::env::var_os("ZDOTDIR") {
                        env.insert("MIDTERM_ORIG_ZDOTDIR".into(), orig.to_string_lossy().into_owned());
                    }
                    env.insert("ZDOTDIR".into(), zdotdir.to_string_lossy().into_owned());
                    env.insert("MIDTERM_SHELL_INTEGRATION".into(), script.to_string_lossy().into_owned());
                    if opts.prompt {
                        env.insert("MIDTERM_PROMPT".into(), "1".into());
                        own_prompt = true;
                    }
                    env.insert("MIDTERM_THEME".into(), if opts.dark { "dark" } else { "light" }.into());
                    if let Some(cmd) = opts.restore.as_ref().and_then(|r| r.run.as_deref()) {
                        env.insert("MIDTERM_RUN".into(), cmd.into());
                    }
                    if opts.autosuggest {
                        env.insert("MIDTERM_AUTOSUGGEST".into(), "1".into());
                    }
                }
            }

            let options = tty::Options {
                shell: Some(tty::Shell::new(shell, args)),
                working_directory: cwd,
                env,
                ..Default::default()
            };
            let pty = tty::new(&options, window_size(dims, cell), id as u64)?;

            // alacritty deja el fd en modo no bloqueante; nosotros usamos hilos bloqueantes.
            if let Ok(flags) = rustix::fs::fcntl_getfl(pty.file()) {
                let _ = rustix::fs::fcntl_setfl(pty.file(), flags - rustix::fs::OFlags::NONBLOCK);
            }
            let writer = pty.file().try_clone()?;
            let reader = pty.file().try_clone()?;
            (pty, reader, writer)
        };
        #[cfg(windows)]
        let (pty, reader, writer, shell_name) = Pty::spawn(
            &shell,
            cwd.as_deref().unwrap_or_else(|| Path::new(".")),
            opts.integration,
            opts.restore.as_ref().and_then(|r| r.run.as_deref()),
            env,
            window_size(dims, cell),
        )?;
        shared.lock().reserve_prompt = own_prompt && !restored;
        let dirty = Arc::new(AtomicBool::new(false));
        let activity = Arc::new(AtomicU8::new(Activity::Idle as u8));
        let reports = Arc::new(AtomicBool::new(false));
        let meta_stamp = Arc::new(AtomicU64::new(0));

        std::thread::Builder::new().name(format!("pty-write-{id}")).stack_size(64 * 1024).spawn(move || {
            queue.run(writer);
        })?;

        {
            let shared = shared.clone();
            let dirty = dirty.clone();
            let activity = (activity.clone(), reports.clone(), meta_stamp.clone());
            let reply = tx.clone();
            // Leer del PTY e interpretar van en hilos distintos: el kernel entrega la salida en
            // trozos de 1 KB, y con los dos pasos en serie cada trozo esperaba al anterior.
            let inbox = Arc::new(Inbox::default());
            #[cfg(windows)]
            let directory = pty.directory.clone();
            let feeder = inbox.clone();
            #[cfg(target_os = "linux")]
            let shell = ShellExit::watch(rustix::process::Pid::from_child(pty.child()));
            std::thread::Builder::new().name(format!("pty-read-{id}")).stack_size(64 * 1024).spawn(move || {
                pty_reader(
                    reader,
                    #[cfg(target_os = "linux")]
                    shell,
                    &feeder,
                )
            })?;
            std::thread::Builder::new().name(format!("pty-parse-{id}")).stack_size(256 * 1024).spawn(move || {
                reader_loop(
                    id,
                    #[cfg(windows)]
                    directory,
                    (first_block, mark_key),
                    &inbox,
                    shared,
                    dirty,
                    activity,
                    reply,
                    proxy,
                )
            })?;
        }

        Ok(Pane {
            shared,
            tx,
            pty: Some(pty),
            dirty,
            activity,
            reports,
            meta_stamp,
            meta: Default::default(),
            dims,
            title: None,
            title_block: None,
            cwd_label: String::new(),
            cwd_path: String::new(),
            selected_block: None,
            done_folded: None,
            scroll_accum: 0.0,
            shell_name,
            #[cfg(windows)]
            profile: windows::restorable(&shell).then_some(shell),
            agent: None,
            probe: None,
            goal: Default::default(),
            own_prompt,
            prompt_since: None,
            scrolled_at: None,
        })
    }

    /// Ha llegado un prompt: si es el primero del prompt propio, empieza el fundido de sus chips.
    pub fn prompt_arrived(&mut self) {
        if self.own_prompt && self.prompt_since.is_none() {
            self.prompt_since = Some(Instant::now());
        }
    }

    /// Paso del fundido del primer prompt y cuándo toca el siguiente, o `None` si no hay.
    pub fn prompt_fade(&self) -> Option<(u64, Instant)> {
        let since = self.prompt_since.filter(|_| !crate::anim::off())?;
        let ms = since.elapsed().as_millis() as u64;
        (ms < PROMPT_FADE_MS).then(|| {
            let step = ms / PROMPT_FADE_FRAME_MS;
            (step, since + Duration::from_millis((step + 1) * PROMPT_FADE_FRAME_MS))
        })
    }

    /// Opacidad de los chips del prompt (1 = del todo), con una curva que frena al final.
    pub fn prompt_alpha(&self) -> f32 {
        let Some((step, _)) = self.prompt_fade() else { return 1.0 };
        let x = ((step + 1) * PROMPT_FADE_FRAME_MS) as f32 / PROMPT_FADE_MS as f32;
        1.0 - (1.0 - x.min(1.0)).powi(3)
    }

    /// Se ha desplazado por el historial: la barra de desplazamiento sale (o sigue) a la vista.
    pub fn scrolled(&mut self) {
        self.scrolled_at = Some(Instant::now());
    }

    /// Paso de la barra de desplazamiento (0 mientras está quieta, luego uno por frame del
    /// fundido) y cuándo toca el siguiente, o `None` si ya no se ve.
    pub fn scrollbar(&self) -> Option<(u64, Instant)> {
        let since = self.scrolled_at?;
        let ms = since.elapsed().as_millis() as u64;
        let fade = ms.checked_sub(SCROLLBAR_HOLD_MS);
        match fade {
            None => Some((0, since + Duration::from_millis(SCROLLBAR_HOLD_MS))),
            // Sin animaciones se quita sin fundirse.
            Some(f) if f < SCROLLBAR_FADE_MS && !crate::anim::off() => {
                let step = f / PROMPT_FADE_FRAME_MS + 1;
                Some((step, since + Duration::from_millis(SCROLLBAR_HOLD_MS + step * PROMPT_FADE_FRAME_MS)))
            },
            Some(_) => None,
        }
    }

    /// Opacidad de la barra de desplazamiento (0 = no se ve), con una curva que frena al final.
    pub fn scrollbar_alpha(&self) -> f32 {
        match self.scrollbar() {
            None => 0.0,
            Some((0, _)) => 1.0,
            Some((step, _)) => {
                let x = (step * PROMPT_FADE_FRAME_MS) as f32 / SCROLLBAR_FADE_MS as f32;
                (1.0 - x.min(1.0)).powi(2)
            },
        }
    }

    /// El programa está leyendo una contraseña: el terminal no hace eco y va por líneas
    /// (`sudo`, `ssh`, `read -s`). Los editores y la propia shell quitan el eco pero leen
    /// tecla a tecla.
    #[cfg(windows)]
    pub fn reading_secret(&self) -> bool {
        // ConPTY no da el modo de eco. Ocultar las teclas fuera de un prompt conocido.
        !self.shared.lock().at_prompt
    }

    #[cfg(unix)]
    pub fn reading_secret(&self) -> bool {
        use rustix::termios::LocalModes;
        rustix::termios::tcgetattr(self.pty().file())
            .is_ok_and(|t| !t.local_modes.contains(LocalModes::ECHO) && t.local_modes.contains(LocalModes::ICANON))
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.tx.send(bytes);
        }
    }

    /// Contesta a una pregunta del programa. Si no lee su entrada, se pierde (ver `PtyInput::reply`).
    pub fn reply(&self, bytes: impl Into<Vec<u8>>) {
        self.tx.reply(bytes);
    }

    /// Envía un prompt completo (posiblemente multilínea) al agente o shell del panel y pulsa Enter.
    /// Si la app usa bracketed paste (Claude Code, Codex…), envía el bloque pegado y, tras una
    /// breve pausa, `\r` para que lo despache como mensaje. Con el agente esperando un permiso o
    /// una respuesta no manda nada y devuelve `false` (ver `deliver_prompt`).
    pub fn send_prompt(&self, text: &str) -> bool {
        let bracketed = self.shared.lock().term.mode().contains(TermMode::BRACKETED_PASTE);
        let shared = self.shared.clone();
        let tx = self.tx.clone();
        deliver_prompt(text, bracketed, move |bytes| tx.send(bytes), move || shared.lock().blocked())
    }

    /// El programa del panel dice que espera al usuario: un permiso, una pregunta…
    pub fn waiting(&self) -> bool {
        self.shared.lock().blocked()
    }

    /// Hay un agente que no cuenta su estado y en pantalla parece que pregunta algo (ver `asking`).
    pub fn may_be_asking(&self) -> bool {
        let s = self.shared.lock();
        self.agent.is_some() && s.program.is_empty() && crate::asking::on_screen(&s.term)
    }

    /// El panel gana o pierde el foco. Si el programa lo ha pedido (modo 1004) se le cuenta,
    /// como hacen otros terminales al cambiar de pestaña o de panel: Claude Code, sin foco,
    /// anima a medio ritmo, deja quieto el título y no prepara la sugerencia del siguiente prompt.
    pub fn set_focus(&self, focused: bool) {
        let mut s = self.shared.lock();
        s.focused = focused;
        // Con el candado puesto: así no se cruza con el `CSI O` del hilo lector (`report_blur`).
        if s.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.write(if focused { &b"\x1b[I"[..] } else { b"\x1b[O" });
        }
    }

    pub fn resize(&mut self, dims: Dims, cell: (f32, f32)) {
        if dims == self.dims {
            return;
        }
        self.dims = dims;
        let mut s = self.shared.lock();
        s.term.resize(dims);
        // Al reajustar las líneas, las filas cambian de sitio.
        s.above_hint.set(None);
        drop(s);
        if let Some(pty) = self.pty.as_mut() {
            pty.on_resize(window_size(dims, cell));
        }
    }

    pub fn activity(&self) -> Activity {
        Activity::from_u8(self.activity.load(Ordering::Acquire))
    }

    /// Lo que la etiqueta de la pestaña necesita del terminal. Solo lo bloquea para leerlo si
    /// ha llegado alguna marca de la shell o del programa desde la última vez: la etiqueta se
    /// pide en cada frame y, con salida a tope, cada bloqueo es una espera.
    pub fn label_meta(&self) -> LabelMeta {
        let stamp = self.meta_stamp.load(Ordering::Acquire);
        if let Some((at, meta)) = &*self.meta.borrow() {
            if *at == stamp {
                return meta.clone();
            }
        }
        let meta = {
            let s = self.shared.lock();
            (s.integration, s.running().map(|b| (b.id, b.command.clone())), s.program_app.clone())
        };
        *self.meta.borrow_mut() = Some((stamp, meta.clone()));
        meta
    }

    /// ¿Puede haber un agente en el panel? Se ha reconocido uno por su proceso o el programa
    /// cuenta su estado. Si no, `agentstatus::status` no daría nada y no hace falta bloquear el
    /// terminal para preguntarlo (se pregunta en cada frame, por cada panel).
    pub fn may_have_agent(&self) -> bool {
        self.agent.is_some() || self.reports.load(Ordering::Acquire)
    }

    pub fn pid(&self) -> u32 {
        #[cfg(unix)]
        return self.pty().child().id();
        #[cfg(windows)]
        self.pty().pid()
    }

    fn pty(&self) -> &Pty {
        self.pty.as_ref().expect("el PTY solo se suelta en `drop`")
    }

    fn foreground(&self) -> Option<i32> {
        #[cfg(unix)]
        return agents::foreground_pgid(self.pty().file());
        #[cfg(windows)]
        self.pty().foreground()
    }

    /// ¿Hay algún proceso en primer plano distinto de la shell? Solo `tcgetpgrp`, sin enumerar PIDs.
    pub fn has_foreground_process(&self) -> bool {
        let shell = self.pid() as i32;
        self.foreground().is_some_and(|g| g != shell)
    }

    /// Procesos del grupo en primer plano (lo que se ejecuta), si no es la shell.
    pub fn foreground_pids(&self) -> Vec<i32> {
        let shell = self.pid() as i32;
        match self.foreground() {
            Some(g) if g != shell => agents::group(g),
            _ => Vec::new(),
        }
    }

    /// Mira qué grupo de procesos tiene el terminal y, si es otro, si es un agente. Mientras no
    /// cambia solo cuesta una llamada al sistema; un programa que no lo es se vuelve a mirar
    /// durante unos segundos, por si es un lanzador (`npx`, un script…) que aún no lo ha
    /// arrancado. Devuelve `true` si cambia el agente.
    pub fn refresh_agent(&mut self) -> bool {
        let shell = self.pid() as i32;
        let pgid = self.foreground().filter(|&g| g != shell);
        let now = Instant::now();
        let agent = match (pgid, self.probe.as_mut()) {
            (None, _) => {
                self.probe = None;
                None
            },
            (Some(g), Some(p)) if p.pgid == g => {
                let settled = self.agent.is_some() || now - p.since > AGENT_RETRY_FOR;
                if settled || now - p.last < AGENT_RETRY_EVERY {
                    return false;
                }
                p.last = now;
                agents::detect(g)
            },
            (Some(g), _) => {
                self.probe = Some(Probe { pgid: g, since: now, last: now });
                agents::detect(g)
            },
        };
        let changed = agent != self.agent;
        self.agent = agent;
        changed
    }

    /// Con Claude Code sin tema en el título («Claude Code», como tras un `/goal`) o con
    /// Antigravity, busca el tema de su conversación (ver `goal`). Marca `redraw` si cambia al
    /// instante y devuelve una petición si hace falta leer el resumen en segundo plano.
    pub fn refresh_goal(&mut self, redraw: &mut bool) -> Option<crate::goal::AgyQuery> {
        let Some(agent) = self.agent.filter(|a| matches!(a, Agent::Claude | Agent::Antigravity)) else {
            *redraw |= self.goal.forget();
            return None;
        };
        let name = crate::agentstatus::agent_name(agent);
        let generic = self.title.as_deref().is_none_or(|t| {
            let t = t.trim();
            t.is_empty()
                || t.eq_ignore_ascii_case(&name)
                || (agent == Agent::Antigravity && t.eq_ignore_ascii_case("agy"))
        });
        if !generic || !self.goal.due() {
            return None;
        }
        let pids = self.foreground_pids();
        match agent {
            Agent::Claude => {
                *redraw |= self.goal.refresh(&pids);
                None
            },
            Agent::Antigravity => {
                let (changed, query) = self.goal.refresh_antigravity(&pids);
                *redraw |= changed;
                query
            },
            _ => None,
        }
    }

    /// Aplica el título de Antigravity leído en segundo plano. Devuelve `true` si cambia.
    pub fn apply_agent_topic(&mut self, id: &str, title: Option<String>) -> bool {
        self.agent == Some(Agent::Antigravity) && self.goal.apply_antigravity(id, title)
    }

    /// Directorio actual de la shell (vía el PID, no necesita integración).
    pub fn cwd(&self) -> Option<PathBuf> {
        process_cwd(self.pid())
    }

    pub fn refresh_cwd_label(&mut self) {
        if let Some(cwd) = self.cwd() {
            let home = config::home_dir();
            self.cwd_label = if cwd == home {
                "~".into()
            } else {
                cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
            };
            self.cwd_path = tilde_path(&cwd, &home);
        }
    }
}

/// La ruta con la home abreviada: «~», «~/Dev», «/tmp».
pub fn tilde_path(path: &std::path::Path, home: &std::path::Path) -> String {
    let home_ok = !home.as_os_str().is_empty() && home != std::path::Path::new("/");
    match path.strip_prefix(home) {
        Ok(rest) if home_ok && rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if home_ok => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

fn window_size(d: Dims, cell: (f32, f32)) -> WindowSize {
    WindowSize {
        num_lines: d.rows as u16,
        num_cols: d.cols as u16,
        cell_width: cell.0 as u16,
        cell_height: cell.1 as u16,
    }
}

/// Lo que el hilo que lee el PTY deja para el que lo interpreta.
#[derive(Default)]
struct Inbox {
    state: std::sync::Mutex<InboxState>,
    /// Hay datos (o se ha cerrado el PTY).
    data: std::sync::Condvar,
    /// Vuelve a haber sitio.
    room: std::sync::Condvar,
}

#[derive(Default)]
struct InboxState {
    bytes: Vec<u8>,
    closed: bool,
}

/// Con esto pendiente, el lector espera: así el programa sigue frenado por el terminal (un ⌃C
/// corta la salida enseguida) y el terminal no se bloquea más de lo que tarda este tramo.
const INBOX_MAX: usize = 64 * 1024;

enum Taken {
    Data,
    Timeout,
    Closed,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pasa a `into` todo lo pendiente, esperando (como mucho hasta `deadline`) si no hay nada.
    fn take(&self, into: &mut Vec<u8>, deadline: Option<Instant>) -> Taken {
        let mut st = self.lock();
        while st.bytes.is_empty() {
            if st.closed {
                return Taken::Closed;
            }
            st = match deadline {
                None => self.data.wait(st).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let Some(left) = d.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) else {
                        return Taken::Timeout;
                    };
                    self.data.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0
                },
            };
        }
        into.clear();
        let full = st.bytes.len() >= INBOX_MAX;
        std::mem::swap(&mut st.bytes, into);
        drop(st);
        if full {
            self.room.notify_one();
        }
        Taken::Data
    }
}

/// En macOS el PTY se cierra al acabar la shell. En Linux sigue abierto mientras lo tenga cualquier
/// otro proceso: con un servidor en segundo plano, `exit` dejaría la pestaña puesta, y cerrarla,
/// sus hilos y su historial en memoria hasta que acabase el servidor. Aquí se mira también la shell.
#[cfg(target_os = "linux")]
struct ShellExit {
    /// Ninguno si el kernel no lo tiene (Linux < 5.3): entonces solo cuenta el PTY.
    pidfd: Option<std::os::fd::OwnedFd>,
    /// Ya ha acabado: hasta cuándo se lee lo que quede.
    until: Option<Instant>,
}

#[cfg(target_os = "linux")]
impl ShellExit {
    /// Con la shell acabada, el último texto ya está en el PTY: se lee hasta que no haya más durante
    /// `QUIET`, y como mucho `LAST` (lo que siga escribiendo otro proceso no tiene fin).
    const QUIET: Duration = Duration::from_millis(100);
    const LAST: Duration = Duration::from_secs(2);

    fn watch(shell: rustix::process::Pid) -> Self {
        let pidfd = rustix::process::pidfd_open(shell, rustix::process::PidfdFlags::empty()).ok();
        ShellExit { pidfd, until: None }
    }

    /// Espera a que haya algo que leer en `pty`. False: la shell ha acabado y ya no queda nada suyo.
    fn wait(&mut self, pty: &std::fs::File) -> bool {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let Some(pidfd) = &self.pidfd else { return true };
        loop {
            let mut fds = [PollFd::new(pty, PollFlags::IN), PollFd::new(pidfd, PollFlags::IN)];
            let (watched, quiet) = match self.until {
                Some(until) if Instant::now() >= until => return false,
                Some(_) => (1, Some(Timespec { tv_sec: 0, tv_nsec: Self::QUIET.subsec_nanos().into() })),
                None => (2, None),
            };
            match poll(&mut fds[..watched], quiet.as_ref()) {
                Ok(0) => return false,
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return true,
                Ok(_) => {},
            }
            if !fds[1].revents().is_empty() {
                self.until = Some(Instant::now() + Self::LAST);
            }
            if !fds[0].revents().is_empty() {
                return true;
            }
        }
    }
}

/// Lee el PTY sin parar y lo deja en `inbox`; al cerrarse, lo marca.
fn pty_reader(mut reader: std::fs::File, #[cfg(target_os = "linux")] mut shell: ShellExit, inbox: &Inbox) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        #[cfg(target_os = "linux")]
        if !shell.wait(&reader) {
            break;
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            },
            Err(_) => break,
        };
        let mut st = inbox.lock();
        while st.bytes.len() >= INBOX_MAX {
            st = inbox.room.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        let empty = st.bytes.is_empty();
        st.bytes.extend_from_slice(&buf[..n]);
        drop(st);
        if empty {
            inbox.data.notify_one();
        }
    }
    inbox.lock().closed = true;
    inbox.data.notify_one();
}

/// Un programa acaba de pedir los eventos de foco (modo 1004) en un panel sin foco: se le dice
/// ya, porque hasta el primer cambio se daría por enfocado (Claude Code en las pestañas de fondo
/// que reanuda la sesión guardada). Con el candado puesto, como en `Pane::set_focus`.
fn report_blur(s: &Shared, was: &mut bool, reply: &PtyInput) {
    let on = s.term.mode().contains(TermMode::FOCUS_IN_OUT);
    if on && !*was && !s.focused {
        reply.reply(*b"\x1b[O");
    }
    *was = on;
}

/// Una clave nueva para las marcas de la shell de un panel (ver `Scanner::with_key`).
fn mark_key() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // Sin el generador del sistema: SipHash con las claves aleatorias de std.
        use std::hash::{BuildHasher, Hasher};
        let half = |i: usize| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_usize(i);
            h.finish().to_le_bytes()
        };
        b[..8].copy_from_slice(&half(0));
        b[8..].copy_from_slice(&half(1));
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[allow(clippy::too_many_arguments)]
fn reader_loop(
    id: usize,
    #[cfg(windows)] directory: windows::Directory,
    (first_block, mark_key): (u64, String),
    inbox: &Inbox,
    shared: Arc<FairMutex<Shared>>,
    dirty: Arc<AtomicBool>,
    (activity, reports, meta_stamp): (Arc<AtomicU8>, Arc<AtomicBool>, Arc<AtomicU64>),
    reply: PtyInput,
    proxy: EventLoopProxy<UserEvent>,
) {
    let mut buf = Vec::new();
    let mut scratch = Vec::new();
    let mut events = Vec::new();
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let mut scanner = Scanner::with_key(mark_key.into_bytes());
    scanner.start_at(first_block);
    let mut focus_mode = false;
    let mut marks = crate::blocks::MarkWatch::default();
    let mut codex_turn = codex::Turn::default();
    let notify = |dirty: &AtomicBool| {
        if !dirty.swap(true, Ordering::AcqRel) {
            let _ = proxy.send_event(UserEvent::Wakeup(id));
        }
    };

    loop {
        // Actualizaciones sincronizadas (DECSET 2026): no esperar más allá del plazo.
        let sync = parser.sync_timeout().sync_timeout();
        match inbox.take(&mut buf, sync.or_else(|| codex_turn.deadline())) {
            Taken::Data => {},
            // Han llegado todos los bytes del turno. Resolverlo aunque el PTY quede en silencio.
            Taken::Timeout if sync.is_none() => buf.clear(),
            Taken::Timeout => {
                let mut s = shared.lock();
                guard::stop_sync(&mut parser, &mut s.term);
                report_blur(&s, &mut focus_mode, &reply);
                marks.output(&s.term, &s.above_hint, false, false);
                drop(s);
                notify(&dirty);
                continue;
            },
            Taken::Closed => break,
        }

        events.clear();
        // Tras una copia enorme (OSC 52), la memoria vuelve.
        if scratch.capacity() > 1024 * 1024 {
            scratch = Vec::new();
        }
        let out = scanner.filtered(&buf, &mut scratch, &mut events);
        // Antes de procesar el resto: las preguntas van seguidas de un DA1 que contesta el
        // emulador, y nuestras respuestas tienen que llegar antes que la suya (y en orden).
        for ev in &events {
            match ev {
                ScanEvent::StatusQuery => reply.reply(STATUS_REPLY),
                ScanEvent::VersionQuery => reply.reply(VERSION_REPLY),
                _ => {},
            }
        }

        let mut notices = Vec::new();
        let was_buffered = parser.sync_timeout().sync_timeout().is_some();
        let buffered;
        {
            let mut s = shared.lock();
            if !buf.is_empty() {
                s.last_output = Some(Instant::now());
            }
            // Con 133;B se procesa hasta ahí, se mira dónde está el cursor y luego el resto.
            let input = events.iter().rev().find_map(|e| match e {
                ScanEvent::InputStart { id, at } => Some((*id, *at)),
                _ => None,
            });
            // El agente que lanzó la pantalla de inicio empieza: lo de antes (prompt y orden) se borra.
            let wipe = events.iter().find_map(|e| match e {
                ScanEvent::CommandStart { id, at, .. } if s.veiled() => Some((*id, *at)),
                _ => None,
            });
            let mut input_at = None;
            let mut from = 0;
            let mut cuts = [input.map(|(_, at)| (at, false)), wipe.map(|(_, at)| (at, true))];
            // Como mucho dos cortes. Evita reservar un vector en cada lectura del PTY.
            if matches!(cuts, [Some((a, _)), Some((b, _))] if b < a) {
                cuts.swap(0, 1);
            }
            for (at, wipe) in cuts.into_iter().flatten().filter(|(at, _)| *at <= out.len()) {
                guard::advance(&mut parser, &mut s.term, &out[from..at]);
                from = at;
                if wipe {
                    wipe_all(&mut s.term);
                } else if let Some((bid, _)) = input {
                    input_at = crate::history::input_offset(&s, bid);
                }
            }
            guard::advance(&mut parser, &mut s.term, &out[from..]);
            buffered = parser.sync_timeout().sync_timeout().is_some();
            marks.output(&s.term, &s.above_hint, scanner.take_marked(), buffered);
            report_blur(&s, &mut focus_mode, &reply);
            if !events.is_empty() || codex_turn.deadline().is_some() {
                codex_turn.update(&mut events, s.program_since.is_some(), &s.term, buffered, Instant::now());
            }
            // Todo lo que entra en la etiqueta de la pestaña cambia aquí, con algún evento.
            if !events.is_empty() {
                meta_stamp.fetch_add(1, Ordering::Release);
            }
            for ev in events.drain(..) {
                match ev {
                    #[cfg(windows)]
                    ScanEvent::Directory(path) => {
                        *directory.lock().unwrap() = path;
                    },
                    ScanEvent::PromptStart(bid) => {
                        s.integration = true;
                        s.at_prompt = true;
                        s.input_at = None;
                        s.forget_program();
                        s.block_mut(bid);
                        while s.blocks.len() > MAX_BLOCKS {
                            s.blocks.pop_front();
                        }
                        notices.push(UserEvent::Prompt(id));
                    },
                    ScanEvent::InputStart { id: bid, .. } => {
                        if s.at_prompt && s.blocks.back().map(|b| b.id) == Some(bid) {
                            s.input_at = input_at;
                        }
                    },
                    ScanEvent::CommandStart { id: bid, command, exact, .. } => {
                        s.at_prompt = false;
                        s.input_at = None;
                        s.forget_program();
                        let bare = wipe.is_some_and(|(id, _)| id == bid);
                        if bare {
                            s.veil = None;
                        }
                        let b = s.block_mut(bid);
                        b.command = command;
                        b.exact = exact;
                        b.started = Some(Instant::now());
                        b.bare = bare;
                    },
                    ScanEvent::Private(bid) => s.block_mut(bid).private = true,
                    ScanEvent::CommandEnd { id: bid, exit } => {
                        s.forget_program();
                        let b = s.block_mut(bid);
                        if b.started.is_some() && b.finished.is_none() {
                            b.finished = Some(Instant::now());
                            b.exit = exit;
                            let secs = b.duration().map(|d| d.as_secs_f32()).unwrap_or(0.0);
                            notices.push(UserEvent::CommandDone { pane: id, exit, secs });
                        }
                    },
                    ScanEvent::StatusQuery | ScanEvent::VersionQuery => {},
                    ScanEvent::Status { task, state, info } => {
                        let was_blocked = s.blocked();
                        let prev_msg = s.program_msg.clone();
                        let prev_kind = s.program_kind.clone();
                        if info.app.is_some() {
                            s.program_app = info.app;
                        }
                        if task.is_empty() {
                            s.program_msg = info.msg;
                        }
                        if state == ProgramState::Blocked {
                            s.program_kind = info.kind;
                            if !was_blocked {
                                s.program_changed = Some(Instant::now());
                            }
                        }
                        let finished = s.set_status(task, state);
                        if !s.blocked() {
                            s.program_kind = None;
                        }
                        let prompt_changed = s.blocked() && (s.program_msg != prev_msg || s.program_kind != prev_kind);
                        if (!was_blocked && s.blocked()) || prompt_changed {
                            notices.push(UserEvent::AgentWaiting(id));
                        }
                        if let Some((ok, secs)) = finished {
                            let exit = Some(if ok { 0 } else { 1 });
                            notices.push(UserEvent::CommandDone { pane: id, exit, secs });
                            notices.push(UserEvent::AgentDone { pane: id, ok, secs });
                        }
                    },
                    ScanEvent::StatusClear(None) => s.forget_program(),
                    ScanEvent::StatusClear(Some(task)) => {
                        s.program.retain(|(t, _)| *t != task);
                        if !s.blocked() {
                            s.program_kind = None;
                        }
                    },
                    ScanEvent::Progress(on) => s.progress = on,
                }
            }
            if !buffered && s.program_app.as_deref() == Some("codex") && s.program_kind.as_deref() == Some("question") {
                if let Some(question) = codex::dialog(&s.term) {
                    s.program_msg = Some(question);
                }
            }
            latest(&mut notices);
            reports.store(!s.program.is_empty(), Ordering::Release);
            let now = s.activity() as u8;
            if activity.swap(now, Ordering::AcqRel) != now {
                notices.push(UserEvent::Activity);
            }
            if s.at_prompt && s.integration {
                trim_top_blank_rows(&mut s.term);
            }
            // En cuanto algo mueve el cursor (el prompt, o lo que escriba el .zshrc) ya no se
            // reserva nada: se dibuja donde está.
            if s.reserve_prompt {
                let t = &s.term;
                let untouched = t.grid().cursor.point == Default::default()
                    && t.history_size() == 0
                    && !t.mode().contains(TermMode::ALT_SCREEN);
                s.reserve_prompt = untouched;
            }
        }
        for n in notices {
            let _ = proxy.send_event(n);
        }
        // Dentro de DECSET 2026 la pantalla no cambia hasta el cierre (`?2026l`): no despertar en vano.
        if !(was_buffered && buffered) {
            notify(&dirty);
        }
    }
    let _ = proxy.send_event(UserEvent::Exited(id));
}

/// Deja el último aviso de cada tipo: miles de turnos en una sola lectura del PTY no los ha hecho
/// ningún programa, y el hilo principal tendría que atenderlos uno a uno.
fn latest(notices: &mut Vec<UserEvent>) {
    let kinds: Vec<_> = notices.iter().map(std::mem::discriminant).collect();
    let mut i = 0;
    notices.retain(|_| {
        i += 1;
        !kinds[i..].contains(&kinds[i - 1])
    });
}

/// Borra el terminal entero, pantalla e historial, y deja el cursor arriba (como `clear`).
fn wipe_all<T: EventListener>(term: &mut Term<T>) {
    use alacritty_terminal::vte::ansi::{ClearMode, Handler};
    term.selection = None;
    // En la pantalla principal lo borrado pasa al historial: por eso se vacía después.
    term.clear_screen(ClearMode::All);
    term.grid_mut().clear_history();
    term.goto(0, 0);
}

/// Con la pantalla recién abierta o limpia, sube el prompt hasta la primera fila.
///
/// Muchos prompts empiezan con líneas vacías (`add_newline` de starship, o una línea de
/// relleno que solo tiene contenido dentro de un repo). Arriba del todo solo dejan un hueco
/// raro bajo las pestañas, así que se quitan las filas en blanco que hay por encima del
/// cursor. Solo actúa si no hay historial: entre comandos el prompt se queda como lo pinta
/// la shell. Contenido y cursor suben juntos, así que los movimientos relativos de zle
/// (redibujar el prompt, RPROMPT) siguen cuadrando.
pub(crate) fn trim_top_blank_rows<T: EventListener>(term: &mut Term<T>) {
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::TermMode;
    use alacritty_terminal::vte::ansi::{Color, Handler, NamedColor};

    if term.mode().contains(TermMode::ALT_SCREEN) || term.history_size() != 0 {
        return;
    }
    let cursor = term.grid().cursor.point;
    if cursor.line.0 <= 0 {
        return;
    }
    let visible = Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
    let cols = term.columns();
    let blank = |line: i32| {
        let row = &term.grid()[Line(line)];
        (0..cols).all(|c| {
            let cell = &row[Column(c)];
            cell.c == ' '
                && cell.bg == Color::Named(NamedColor::Background)
                && !cell.flags.intersects(visible)
                // Las celdas con la marca del prompt tienen `extra`: lista vacía, no `None`.
                && cell.zerowidth().is_none_or(|z| z.is_empty())
        })
    };
    let n = (0..cursor.line.0).take_while(|&l| blank(l)).count();
    if n == 0 {
        return;
    }
    // delete_lines borra desde la fila del cursor: se lleva arriba, se borra y se devuelve
    // a su sitio menos `n` (sin `goto`, que perdería el ajuste de línea pendiente).
    term.grid_mut().cursor.point.line = Line(0);
    term.delete_lines(n);
    // Borrar desde la fila 0 es un scroll: las filas en blanco pasarían al historial,
    // que estaba vacío (condición de arriba).
    term.grid_mut().clear_history();
    term.grid_mut().cursor.point.line = Line(cursor.line.0 - n as i32);
}

#[cfg(unix)]
pub fn default_shell() -> String {
    if let Ok(s) = std::env::var("SHELL") {
        if !s.is_empty() {
            return s;
        }
    }
    if let Some(s) = ffi::proc::login_shell() {
        return s;
    }
    if cfg!(target_os = "macos") {
        "/bin/zsh".into()
    } else {
        "/bin/sh".into()
    }
}

/// Al abrir la app desde el Finder no hay LANG: lo deducimos del idioma del sistema.
fn default_lang() -> &'static str {
    static LANG: OnceLock<String> = OnceLock::new();
    LANG.get_or_init(|| {
        if let Some(s) = crate::os::locale() {
            let loc = s.trim().split('@').next().unwrap_or("");
            let ok = loc.len() == 5
                && loc.as_bytes()[2] == b'_'
                && loc[..2].chars().all(|c| c.is_ascii_lowercase())
                && loc[3..].chars().all(|c| c.is_ascii_uppercase());
            if ok {
                return format!("{loc}.UTF-8");
            }
        }
        "en_US.UTF-8".to_string()
    })
}

/// Los ficheros de integración con las shells, en la carpeta de datos.
#[derive(Clone)]
struct ShellFiles {
    /// El `ZDOTDIR` con el `.zshenv` que carga `zsh`.
    #[cfg(unix)]
    zdotdir: PathBuf,
    #[cfg(unix)]
    zsh: PathBuf,
    bash: PathBuf,
}

/// Escribe (una vez por arranque) los ficheros de integración con zsh y bash.
fn shell_integration_files() -> Option<ShellFiles> {
    static FILES: OnceLock<Option<ShellFiles>> = OnceLock::new();
    FILES
        .get_or_init(|| {
            let dir = config::data_dir().join("shell");
            #[cfg(unix)]
            let zdotdir = dir.join("zsh");
            #[cfg(unix)]
            std::fs::create_dir_all(&zdotdir).ok()?;
            #[cfg(windows)]
            std::fs::create_dir_all(&dir).ok()?;
            let write = |p: PathBuf, content: &str| -> Option<PathBuf> {
                if std::fs::read_to_string(&p).ok().as_deref() != Some(content) {
                    std::fs::write(&p, content).ok()?;
                }
                Some(p)
            };
            #[cfg(unix)]
            write(zdotdir.join(".zshenv"), ZSHENV)?;
            #[cfg(unix)]
            let zsh = write(dir.join("midterm.zsh"), ZSH_INTEGRATION)?;
            let bash = write(dir.join("midterm.bash"), BASH_INTEGRATION)?;
            Some(ShellFiles {
                #[cfg(unix)]
                zdotdir,
                #[cfg(unix)]
                zsh,
                bash,
            })
        })
        .clone()
}

/// ¿Es un bash 4.4 o posterior? Con uno anterior (el 3.2 de macOS) `--posix -l` lee tus ficheros
/// de login antes que `ENV` y se queda en modo POSIX: se lanza sin integración. Se pregunta una
/// vez por ruta.
#[cfg(unix)]
fn bash_is_modern(path: &str) -> bool {
    /// Se pregunta al abrir el panel, en el hilo de la ventana.
    const WAIT: Duration = Duration::from_secs(1);
    static SEEN: OnceLock<std::sync::Mutex<HashMap<String, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&ok) = seen.lock().unwrap().get(path) {
        return ok;
    }
    let start = Instant::now();
    let mut cmd = std::process::Command::new(path);
    cmd.args(["--norc", "--noprofile", "-c", "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}"]);
    let ok = platform::output_within(&mut cmd, WAIT).is_some_and(|o| {
        let v: Vec<u32> = String::from_utf8_lossy(&o).split_whitespace().filter_map(|n| n.parse().ok()).collect();
        matches!(v[..], [major, minor] if (major, minor) >= (4, 4))
    });
    // Si no ha contestado a tiempo, se le vuelve a preguntar con el siguiente panel.
    if ok || start.elapsed() < WAIT {
        seen.lock().unwrap().insert(path.to_string(), ok);
    }
    ok
}

/// Argumentos y entorno para que bash cargue la integración: `--posix` hace que solo lea `ENV`
/// (el script), que sale del modo POSIX y carga tu configuración como una shell de login (ver
/// `midterm.bash`). `run` es la orden que se reanuda al recuperar la sesión.
fn bash_integration(script: &Path, run: Option<&str>, env: &mut HashMap<String, String>) -> Vec<String> {
    if let Some(orig) = std::env::var_os("ENV") {
        env.insert("MIDTERM_ORIG_ENV".into(), orig.to_string_lossy().into_owned());
    }
    env.insert("ENV".into(), script.to_string_lossy().into_owned());
    env.insert("MIDTERM_BASH_INJECT".into(), "1".into());
    // En modo POSIX el historial por defecto sería ~/.sh_history.
    if std::env::var_os("HISTFILE").is_none() {
        env.insert("HISTFILE".into(), config::home_dir().join(".bash_history").to_string_lossy().into_owned());
        env.insert("MIDTERM_BASH_UNEXPORT_HISTFILE".into(), "1".into());
    }
    if let Some(cmd) = run {
        env.insert("MIDTERM_RUN".into(), cmd.into());
    }
    vec!["--posix".into(), "-l".into()]
}

#[cfg(target_os = "macos")]
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    ffi::proc::cwd(pid as i32)
}

/// Título de la pestaña sin los símbolos con que empiezan los de los agentes, que además se
/// animan mientras trabajan: «✳ Arreglar tests», «⠐ Arreglar tests», «◇  Ready».
pub fn clean_title(t: &str) -> String {
    // Codex alterna estos dos prefijos mientras pregunta. El punto de espera ya lo indica.
    let t =
        t.strip_prefix("[ ! ] Action Required | ").or_else(|| t.strip_prefix("[ . ] Action Required | ")).unwrap_or(t);
    t.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || (!c.is_ascii() && !c.is_alphanumeric()))
        .trim_end()
        .to_string()
}

#[cfg(target_os = "linux")]
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point};
    use std::sync::mpsc;

    /// Un servidor en segundo plano sigue teniendo abierto el terminal: el panel se cierra igual al
    /// salir de la shell, con todo lo que escribió.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_left_behind_does_not_keep_the_pane_open() {
        let script = "trap '' HUP; sleep 20 & seq 20000; echo fin; exit";
        let options = tty::Options {
            shell: Some(tty::Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let pty = tty::new(&options, window_size(Dims { cols: 80, rows: 24 }, (8.0, 16.0)), 0).unwrap();
        let flags = rustix::fs::fcntl_getfl(pty.file()).unwrap();
        rustix::fs::fcntl_setfl(pty.file(), flags - rustix::fs::OFlags::NONBLOCK).unwrap();
        let (inbox, mut all, mut part) = (Arc::new(Inbox::default()), Vec::new(), Vec::new());
        let (reader, feeder) = (pty.file().try_clone().unwrap(), inbox.clone());
        let shell = ShellExit::watch(rustix::process::Pid::from_child(pty.child()));
        let start = Instant::now();
        std::thread::spawn(move || pty_reader(reader, shell, &feeder));
        while let Taken::Data = inbox.take(&mut part, None) {
            all.append(&mut part);
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(
            all.ends_with(b"20000\r\nfin\r\n"),
            "{}",
            String::from_utf8_lossy(&all[all.len().saturating_sub(40)..])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_bash_that_does_not_answer_is_asked_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bash");
        // Lo escribe otro proceso: así ningún otro test hereda el fichero abierto para escribir.
        let script = |body: &str| {
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$0\" && chmod +x \"$0\""]).arg(&path).arg(body);
            assert!(sh.status().unwrap().success());
        };
        let path = path.to_str().unwrap();
        script("exec sleep 30");
        let start = Instant::now();
        assert!(!bash_is_modern(path));
        assert!(start.elapsed() < Duration::from_secs(10));
        script("echo 5 2");
        assert!(bash_is_modern(path));
        // Ya contestó: no se le vuelve a preguntar.
        script("echo 3 2");
        assert!(bash_is_modern(path));
    }

    #[test]
    fn bash_loads_the_integration_through_env_in_posix_mode() {
        let mut env = HashMap::new();
        let args = bash_integration(Path::new("/x/midterm.bash"), Some("claude --resume 1"), &mut env);
        assert_eq!(args, ["--posix", "-l"]);
        assert_eq!(env.get("ENV").map(String::as_str), Some("/x/midterm.bash"));
        assert_eq!(env.get("MIDTERM_BASH_INJECT").map(String::as_str), Some("1"));
        assert_eq!(env.get("MIDTERM_RUN").map(String::as_str), Some("claude --resume 1"));
        // Sin HISTFILE propio, el de bash (en modo POSIX sería ~/.sh_history).
        if std::env::var_os("HISTFILE").is_none() {
            assert!(env.get("HISTFILE").is_some_and(|h| Path::new(h).ends_with(".bash_history")));
            assert!(env.contains_key("MIDTERM_BASH_UNEXPORT_HISTFILE"));
        }
        assert!(BASH_INTEGRATION.contains("MIDTERM_BASH_INJECT") && BASH_INTEGRATION.contains("MIDTERM_RUN"));
        // El de macOS es el 3.2: se queda sin integración.
        #[cfg(unix)]
        if std::path::Path::new("/bin/bash").exists() && cfg!(target_os = "macos") {
            assert!(!bash_is_modern("/bin/bash"));
        }
        #[cfg(unix)]
        assert!(!bash_is_modern("/no/existe/bash"));
    }

    /// Las integraciones de zsh y de bash, con la shell de verdad (si está instalada), y el escáner
    /// se entienden: la orden llega como se escribió, con sus saltos de línea.
    #[cfg(unix)]
    #[test]
    fn shells_send_the_command_exactly_as_typed() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            "rm -rf build\ncp -r src out",
            "printf '100%% %s\\n' \"ñ 🦀\" \\\n\t| cat; echo %0A",
            "echo \x01\x1b[31m\x7f",
        ];
        let mut tested = 0;
        for (shell, file, source) in
            [("zsh", "midterm.zsh", ZSH_INTEGRATION), ("bash", "midterm.bash", BASH_INTEGRATION)]
        {
            let installed = std::process::Command::new(shell).arg("--version").output().is_ok();
            if !installed || (shell == "bash" && !bash_is_modern(shell)) {
                continue;
            }
            tested += 1;
            let script = dir.path().join(file);
            std::fs::write(&script, source).unwrap();
            for cmd in cases {
                // bash saca la orden del historial; zsh la recibe.
                let run = "source \"$1\"; [[ -n $BASH_VERSION ]] && { builtin history -s -- \"$2\"; _midterm_hc=$HISTCMD; }; \
                           _midterm_preexec \"$2\"";
                let out = std::process::Command::new(shell)
                    .args([if shell == "zsh" { "-f" } else { "--norc" }, "-i", "-c", run, shell])
                    .arg(&script)
                    .arg(cmd)
                    .env("MIDTERM_KEY", "c0ffee")
                    .env_remove("MIDTERM_PROMPT")
                    .stdin(std::process::Stdio::null())
                    .output()
                    .unwrap();
                let (mut events, mut rest) = (Vec::new(), Vec::new());
                Scanner::with_key(b"c0ffee".to_vec()).feed(&out.stdout, &mut rest, &mut events);
                let got = events.into_iter().find_map(|e| match e {
                    ScanEvent::CommandStart { command, exact, .. } => Some((command, exact)),
                    _ => None,
                });
                let err = String::from_utf8_lossy(&out.stderr);
                assert_eq!(got, Some((Some(cmd.to_string()), true)), "{shell}: {:?}\n{err}", out.stdout);
            }
        }
        assert!(tested > 0 || cfg!(not(target_os = "macos")), "macOS trae zsh");
    }

    /// Entrar en una carpeta cuyo `package.json` no acaba nunca (una tubería) no deja el prompt colgado.
    #[test]
    #[cfg(unix)]
    fn a_folder_cannot_hang_the_zsh_prompt() {
        use std::process::{Command, Stdio};
        if Command::new("zsh").arg("--version").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (script, pipe, ts) = (dir.path().join("midterm.zsh"), dir.path().join("pipe"), dir.path().join("ts [x]"));
        std::fs::write(&script, ZSH_INTEGRATION).unwrap();
        std::fs::create_dir(&pipe).unwrap();
        std::fs::create_dir(&ts).unwrap();
        assert!(Command::new("mkfifo").arg(pipe.join("package.json")).status().unwrap().success());
        std::fs::write(ts.join("package.json"), "{\"devDependencies\": {\"typescript\": \"6\"}}").unwrap();
        for (folder, tech) in [(&pipe, "js"), (&ts, "ts")] {
            let mut zsh = Command::new("zsh")
                .args(["-f", "-i", "-c", "source \"$1\"; tech=; _midterm_tech; print -rn -- \"$tech\"", "zsh"])
                .arg(&script)
                .current_dir(folder)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let start = Instant::now();
            while zsh.try_wait().unwrap().is_none() {
                if start.elapsed() > Duration::from_secs(10) {
                    zsh.kill().unwrap();
                    zsh.wait().unwrap();
                    panic!("zsh se ha quedado esperando en {}", folder.display());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let out = zsh.wait_with_output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), tech, "{}", folder.display());
        }
    }

    #[test]
    fn prompts_never_reach_an_agent_that_is_asking_for_permission() {
        let asking = Arc::new(AtomicBool::new(true));
        let blocked = {
            let asking = asking.clone();
            move || asking.load(Ordering::SeqCst)
        };
        let (tx, rx) = mpsc::channel();
        let to = |tx: &mpsc::Sender<Vec<u8>>| {
            let tx = tx.clone();
            move |bytes| tx.send(bytes).is_ok()
        };
        let later = PASTE_SETTLE * 4;
        // Con el permiso en pantalla no se escribe nada, ni pegado ni como teclas.
        for bracketed in [true, false] {
            assert!(!deliver_prompt("No, don't run that", bracketed, to(&tx), blocked.clone()));
        }
        assert!(rx.recv_timeout(later).is_err());
        // La petición sale entre el texto y el Enter: el Enter no la contesta.
        asking.store(false, Ordering::SeqCst);
        assert!(deliver_prompt("hola", true, to(&tx), blocked.clone()));
        asking.store(true, Ordering::SeqCst);
        assert_eq!(rx.recv().unwrap(), b"\x1b[200~hola\x1b[201~");
        assert!(rx.recv_timeout(later).is_err());
        // Sin nada que contestar, el mensaje y su Enter, sin caracteres de control.
        asking.store(false, Ordering::SeqCst);
        assert!(deliver_prompt("a\x1b[201~\x03b\n", true, to(&tx), blocked.clone()));
        assert_eq!(rx.recv().unwrap(), b"\x1b[200~a[201~b\n\x1b[201~");
        assert_eq!(rx.recv_timeout(later * 10).unwrap(), b"\r");
        assert!(deliver_prompt("ls", false, to(&tx), blocked));
        assert_eq!(rx.recv().unwrap(), b"ls\r");
    }

    #[test]
    fn clipboard_queries_reach_the_permission_prompt_only_for_live_output() {
        struct Capture(mpsc::Sender<Event>);
        impl EventListener for Capture {
            fn send_event(&self, event: Event) {
                if matches!(event, Event::ClipboardLoad(..) | Event::ClipboardStore(..) | Event::PtyWrite(..)) {
                    self.0.send(event).unwrap();
                }
            }
        }

        for screen in [b"".as_slice(), b"old\x1b]52;c;b2xk\x07\x1b]52;c;?\x07"] {
            let (tx, rx) = mpsc::channel();
            let config = term_config(100, CursorShape::Block, false);
            let dims = Dims { cols: 40, rows: 4 };
            let mut term = pane_term(config, &dims, Capture(tx), screen);
            assert!(rx.try_recv().is_err());
            let mut parser: Processor<StdSyncHandler> = Processor::new();
            parser.advance(&mut term, b"\x1b]52;c;?\x07");
            assert!(matches!(rx.try_recv(), Ok(Event::ClipboardLoad(..))));
            assert!(rx.try_recv().is_err());
        }
    }

    fn term(cols: usize, rows: usize) -> Term<VoidListener> {
        Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows }, VoidListener)
    }

    fn feed(t: &mut Term<VoidListener>, bytes: &[u8]) {
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(t, bytes);
    }

    fn row(t: &Term<VoidListener>, line: i32) -> String {
        let r = &t.grid()[Line(line)];
        (0..t.columns()).map(|c| r[Column(c)].c).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn one_notice_of_each_kind_per_read() {
        let mut n = Vec::new();
        for i in 0..1000 {
            n.push(UserEvent::AgentWaiting(1));
            n.push(UserEvent::AgentDone { pane: 1, ok: i == 999, secs: 0.0 });
        }
        n.push(UserEvent::Prompt(1));
        latest(&mut n);
        use UserEvent::{AgentDone, AgentWaiting, Prompt};
        assert!(matches!(n.as_slice(), [AgentWaiting(1), AgentDone { ok: true, .. }, Prompt(1)]));
    }

    #[test]
    fn paths_abbreviate_the_home() {
        let home = std::path::Path::new("/Users/midu");
        let t = |p: &str| tilde_path(std::path::Path::new(p), home);
        assert_eq!(t("/Users/midu"), "~");
        assert_eq!(t("/Users/midu/Dev"), "~/Dev");
        assert_eq!(t("/Users/midu/Dev/midterm"), "~/Dev/midterm");
        assert_eq!(t("/Users/midudev"), "/Users/midudev");
        assert_eq!(t("/tmp"), "/tmp");
        assert_eq!(t("/"), "/");
        assert_eq!(tilde_path(std::path::Path::new("/tmp"), std::path::Path::new("/")), "/tmp");
    }

    #[test]
    fn titles_lose_the_agent_spinner() {
        assert_eq!(clean_title("✳ Fix tab titles"), "Fix tab titles");
        assert_eq!(clean_title("⠐ Fix tab titles"), "Fix tab titles");
        assert_eq!(clean_title("[ ! ] Action Required | Fix tabs | midterm"), "Fix tabs | midterm");
        assert_eq!(clean_title("[ . ] Action Required | Fix tabs | midterm"), "Fix tabs | midterm");
        assert_eq!(clean_title("◇  Ready (midterm) "), "Ready (midterm)");
        assert_eq!(clean_title("~/Dev/midterm"), "~/Dev/midterm");
        assert_eq!(clean_title("Año nuevo"), "Año nuevo");
        assert_eq!(clean_title("✳ "), "");
    }

    #[test]
    fn activity_from_program_status_progress_and_commands() {
        use ProgramState::*;
        let st = |list: &[(&str, ProgramState)]| list.iter().map(|(t, s)| (t.to_string(), *s)).collect::<Vec<_>>();
        // Sin estado del programa: comando en marcha salvo a pantalla completa, o barra de progreso.
        assert_eq!(activity_of(&[], false, false, false), Activity::Idle);
        assert_eq!(activity_of(&[], false, true, false), Activity::Busy);
        assert_eq!(activity_of(&[], false, true, true), Activity::Idle);
        assert_eq!(activity_of(&[], true, false, false), Activity::Busy);
        // Claude Code en reposo sigue siendo un comando en marcha, pero manda lo que dice él.
        assert_eq!(activity_of(&st(&[("", Idle)]), false, true, false), Activity::Idle);
        assert_eq!(activity_of(&st(&[("", Done)]), true, true, false), Activity::Idle);
        assert_eq!(activity_of(&st(&[("", Working)]), false, true, false), Activity::Busy);
        // Un agente en segundo plano trabajando cuenta; uno que espera al usuario, más.
        assert_eq!(activity_of(&st(&[("", Idle), ("a1", Working)]), false, true, false), Activity::Busy);
        assert_eq!(activity_of(&st(&[("", Working), ("a1", Blocked)]), false, true, false), Activity::Waiting);
        assert!(Activity::Waiting > Activity::Busy && Activity::Busy > Activity::Idle);
    }

    #[test]
    fn prompt_with_leading_blank_lines_goes_to_the_top() {
        // Como starship con add_newline y una línea de relleno vacía.
        let mut t = term(20, 6);
        // El PTY convierte cada \n en \r\n.
        feed(&mut t, b"\r\n\x1b[1m                   \x1b[0m\r\n\x1b[33m\xe2\x97\x8e\x1b[0m ");
        trim_top_blank_rows(&mut t);
        assert_eq!(row(&t, 0), "◎");
        assert_eq!(t.grid().cursor.point, Point::new(Line(0), Column(2)));
        assert_eq!(t.history_size(), 0);
        // Lo que se escribe después sigue en su sitio.
        feed(&mut t, b"ls");
        assert_eq!(row(&t, 0), "◎ ls");
    }

    #[test]
    fn keeps_content_and_history() {
        let mut t = term(20, 4);
        feed(&mut t, b"hola\r\n\r\n$ ");
        trim_top_blank_rows(&mut t);
        assert_eq!(row(&t, 0), "hola");
        assert_eq!(t.grid().cursor.point.line, Line(2));

        // Con historial no se toca nada, aunque lo visible arriba esté en blanco.
        let mut t = term(20, 3);
        feed(&mut t, b"a\r\nb\r\nc\r\n\r\n\r\n$ ");
        assert!(t.history_size() > 0);
        let before = t.grid().cursor.point;
        trim_top_blank_rows(&mut t);
        assert_eq!(t.grid().cursor.point, before);
    }
}
