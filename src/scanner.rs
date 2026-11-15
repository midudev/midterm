//! Intercepta las marcas de integración con la shell (OSC 133) en el flujo de bytes del PTY.
//!
//! Cada prompt se "etiqueta" dentro de la propia rejilla del terminal: al recibir `133;A`
//! abrimos un hipervínculo OSC 8 con un URI interno (`midterm:<id>`) que se cierra al empezar
//! el comando (`133;C`). Así las celdas del prompt y del comando escrito llevan la marca,
//! que viaja con el texto al hacer scroll, al redimensionar (reflow) y al salir del historial.
//!
//! El prompt propio de midterm marca además sus chips (carpeta, rama, cambios) con un OSC
//! privado: `OSC 7717;chip=<tipo>` abre uno y `OSC 7717;chip=` lo cierra. Se traducen a la
//! misma marca con el tipo como sufijo (`midterm:<id>:<tipo>`), así el bloque no pierde la marca.
//!
//! También recoge lo que cuenta el programa en primer plano sobre su trabajo, para el indicador
//! de la pestaña: el estado de Claude Code (`OSC 7501`, que solo lo manda si respondemos a su
//! pregunta `OSC 7501;?`) y la barra de progreso de ConEmu / Windows Terminal (`OSC 9;4`).

pub const MARK_SCHEME: &str = "midterm:";

/// Respuesta a `OSC 7501;?`: Claude Code la espera antes de la de DA1 para publicar su estado.
pub const STATUS_REPLY: &[u8] = b"\x1b]7501;?\x1b\\";

/// Estado de una tarea según `OSC 7501` (Claude Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramState {
    Working,
    /// Espera al usuario: un permiso, una pregunta, el login…
    Blocked,
    /// Turno terminado bien.
    Done,
    Error,
    /// En reposo (o un estado que no conocemos).
    Idle,
}

/// Bloque (y tipo de chip, si lo hay) de una marca interna `midterm:<id>[:<chip>]`.
pub fn parse_mark(uri: &str) -> Option<(u64, Option<&str>)> {
    let rest = uri.strip_prefix(MARK_SCHEME)?;
    match rest.split_once(':') {
        Some((id, chip)) => Some((id.parse().ok()?, Some(chip))),
        None => Some((rest.parse().ok()?, None)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    PromptStart(u64),
    // `133;B`: aquí empieza lo que escribe el usuario. `at` es la posición en `out` en ese momento,
    // para leer el cursor justo ahí aunque en el mismo trozo venga más salida.
    InputStart {
        id: u64,
        at: usize,
    },
    CommandStart {
        id: u64,
        command: Option<String>,
    },
    // El comando empieza por espacio: con HIST_IGNORE_SPACE no va al historial (ni al menú de ↑).
    Private(u64),
    CommandEnd {
        id: u64,
        exit: Option<i32>,
    },
    /// `OSC 7501;?`: hay que contestar con `STATUS_REPLY`.
    StatusQuery,
    /// `OSC 7501;state=…`: estado de una tarea; `task` vacío es la sesión principal.
    Status {
        task: String,
        state: ProgramState,
        /// Datos para el panel de agentes, si los manda: quién es (`app=claude-code`), qué hace
        /// (`msg=`, en base64) y qué espera (`kind=permission`…).
        info: StatusInfo,
    },
    /// `OSC 7501;state=clear`: olvida una tarea o, sin `id`, todas.
    StatusClear(Option<String>),
    /// `OSC 9;4;<estado>`: hay una barra de progreso en marcha (1 normal, 3 indeterminada).
    Progress(bool),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusInfo {
    pub app: Option<String>,
    pub msg: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Ground,
    Esc,
    EscInter,
    Csi,
    Osc,
    OscEsc,
    Str,
    StrEsc,
}

const MAX_OSC: usize = 16 * 1024;

pub struct Scanner {
    state: State,
    osc: Vec<u8>,
    osc_overflow: bool,
    mark_open: bool,
    next_id: u64,
    current: u64,
    chips: u64,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner::new()
    }
}

impl Scanner {
    pub fn new() -> Scanner {
        Scanner {
            state: State::Ground,
            osc: Vec::new(),
            osc_overflow: false,
            mark_open: false,
            next_id: 1,
            current: 0,
            chips: 0,
        }
    }

    /// Procesa `input`, escribe en `out` los bytes que deben llegar al parser y en `events`
    /// los eventos de integración encontrados.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>, events: &mut Vec<ScanEvent>) {
        let mut i = 0;
        while i < input.len() {
            if self.state == State::Ground {
                // Camino rápido: copia de golpe todo lo que no sea ESC.
                let start = i;
                while i < input.len() && input[i] != 0x1b {
                    i += 1;
                }
                out.extend_from_slice(&input[start..i]);
                if i < input.len() {
                    self.state = State::Esc; // ESC retenido hasta saber qué viene
                    i += 1;
                }
                continue;
            }
            let b = input[i];
            match self.state {
                State::Ground => unreachable!(),
                State::Esc => match b {
                    b']' => {
                        self.state = State::Osc;
                        self.osc.clear();
                        self.osc_overflow = false;
                    },
                    b'[' => {
                        out.extend_from_slice(b"\x1b[");
                        self.state = State::Csi;
                    },
                    b'P' | b'X' | b'^' | b'_' => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = State::Str;
                    },
                    0x1b => out.push(0x1b),
                    0x20..=0x2f => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = State::EscInter;
                    },
                    _ => {
                        out.push(0x1b);
                        out.push(b);
                        self.state = State::Ground;
                    },
                },
                State::EscInter => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    } else {
                        out.push(b);
                        if (0x30..=0x7e).contains(&b) {
                            self.state = State::Ground;
                        }
                    }
                },
                State::Csi => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    } else {
                        out.push(b);
                        if (0x40..=0x7e).contains(&b) {
                            self.state = State::Ground;
                        }
                    }
                },
                State::Osc => match b {
                    0x07 => {
                        self.finish_osc(true, out, events);
                        self.state = State::Ground;
                    },
                    0x1b => self.state = State::OscEsc,
                    _ => {
                        if self.osc.len() < MAX_OSC {
                            self.osc.push(b);
                        } else {
                            self.osc_overflow = true;
                        }
                    },
                },
                State::OscEsc => {
                    self.finish_osc(false, out, events);
                    if b == b'\\' {
                        self.state = State::Ground;
                    } else {
                        // ESC que no es ST: cierra el OSC y empieza otra secuencia.
                        self.state = State::Esc;
                        continue; // reprocesa este byte en estado Esc
                    }
                },
                State::Str => {
                    out.push(b);
                    if b == 0x1b {
                        self.state = State::StrEsc;
                    } else if b == 0x07 {
                        self.state = State::Ground;
                    }
                },
                State::StrEsc => {
                    out.push(b);
                    self.state = if b == b'\\' { State::Ground } else { State::Str };
                },
            }
            i += 1;
        }
    }

    fn finish_osc(&mut self, bel: bool, out: &mut Vec<u8>, events: &mut Vec<ScanEvent>) {
        if !self.osc_overflow {
            if let Some(rest) = self.osc.strip_prefix(b"133;") {
                let rest = rest.to_vec();
                self.handle_133(&rest, out, events);
                return;
            }
            if let Some(rest) = self.osc.strip_prefix(b"7717;") {
                let rest = rest.to_vec();
                self.handle_chip(&rest, out);
                return;
            }
            if let Some(rest) = self.osc.strip_prefix(b"7501;") {
                events.extend(parse_status(rest));
                return;
            }
            if let Some(rest) = self.osc.strip_prefix(b"9;4").filter(|r| r.is_empty() || r[0] == b';') {
                let state = rest.get(1..).unwrap_or(&[]).split(|b| *b == b';').next().unwrap_or(&[]);
                events.push(ScanEvent::Progress(matches!(state, b"1" | b"3")));
                return;
            }
        }
        out.extend_from_slice(b"\x1b]");
        out.extend_from_slice(&self.osc);
        if bel {
            out.push(0x07);
        } else {
            out.extend_from_slice(b"\x1b\\");
        }
    }

    fn close_mark(&mut self, out: &mut Vec<u8>) {
        if self.mark_open {
            out.extend_from_slice(b"\x1b]8;;\x1b\\");
            self.mark_open = false;
        }
    }

    fn open_mark(&mut self, out: &mut Vec<u8>) {
        let id = self.current;
        out.extend_from_slice(format!("\x1b]8;id=mt{id};{MARK_SCHEME}{id}\x1b\\").as_bytes());
        self.mark_open = true;
    }

    /// Chip del prompt. Fuera de un prompt marcado se descarta (no hay bloque al que pegarlo).
    fn handle_chip(&mut self, payload: &[u8], out: &mut Vec<u8>) {
        if !self.mark_open {
            return;
        }
        let kind: String = payload
            .strip_prefix(b"chip=")
            .unwrap_or(&[])
            .iter()
            .filter(|b| b.is_ascii_alphanumeric() || **b == b'-')
            .take(16)
            .map(|&b| b as char)
            .collect();
        if kind.is_empty() {
            self.open_mark(out);
        } else {
            // Un id distinto por chip: dos chips iguales seguidos no se funden en uno.
            self.chips += 1;
            let (id, n) = (self.current, self.chips);
            out.extend_from_slice(format!("\x1b]8;id=mt{id}c{n};{MARK_SCHEME}{id}:{kind}\x1b\\").as_bytes());
        }
    }

    fn handle_133(&mut self, payload: &[u8], out: &mut Vec<u8>, events: &mut Vec<ScanEvent>) {
        let kind = payload.first().copied().unwrap_or(0);
        let args = payload.get(1..).unwrap_or(&[]).strip_prefix(b";").unwrap_or(&[]);
        match kind {
            b'A' => {
                self.close_mark(out);
                let id = self.next_id;
                self.next_id += 1;
                self.current = id;
                self.open_mark(out);
                events.push(ScanEvent::PromptStart(id));
            },
            // Solo dentro de un prompt marcado: la marca sigue abierta para el comando que se escriba.
            b'B' if self.mark_open => events.push(ScanEvent::InputStart { id: self.current, at: out.len() }),
            b'C' => {
                self.close_mark(out);
                let mut command = None;
                let mut private = false;
                for part in split_once_each(args) {
                    if let Some(cmd) = part.strip_prefix(b"cmd=") {
                        private = cmd.first().is_some_and(|b| b.is_ascii_whitespace());
                        command = Some(String::from_utf8_lossy(cmd).trim().to_string());
                        break;
                    }
                }
                events.push(ScanEvent::CommandStart { id: self.current, command });
                if private {
                    events.push(ScanEvent::Private(self.current));
                }
            },
            b'D' => {
                self.close_mark(out);
                let exit = std::str::from_utf8(args)
                    .ok()
                    .and_then(|s| s.split(';').next())
                    .and_then(|s| s.trim().parse().ok());
                events.push(ScanEvent::CommandEnd { id: self.current, exit });
            },
            _ => {}, // el resto se ignora
        }
    }
}

/// `?` (pregunta) o `state=<estado>[:id=<tarea>][:clave=valor…]`. De lo demás se guarda quién
/// es, qué hace y qué espera (para el panel de agentes).
fn parse_status(payload: &[u8]) -> Option<ScanEvent> {
    if payload.first() == Some(&b'?') {
        return Some(ScanEvent::StatusQuery);
    }
    let (mut state, mut task, mut info) = (None, String::new(), StatusInfo::default());
    let text = |v: &[u8]| {
        let s: String = String::from_utf8_lossy(v).chars().filter(|c| !c.is_control()).take(200).collect();
        (!s.trim().is_empty()).then(|| s.trim().to_string())
    };
    for field in payload.split(|b| *b == b':') {
        if let Some(v) = field.strip_prefix(b"state=") {
            state = Some(v);
        } else if let Some(v) = field.strip_prefix(b"id=") {
            task = String::from_utf8_lossy(v).into_owned();
        } else if let Some(v) = field.strip_prefix(b"app=") {
            info.app = text(v);
        } else if let Some(v) = field.strip_prefix(b"kind=") {
            info.kind = text(v);
        } else if let Some(v) = field.strip_prefix(b"msg=") {
            info.msg = base64(v).and_then(|d| text(&d));
        }
    }
    let state = match state? {
        b"clear" => return Some(ScanEvent::StatusClear((!task.is_empty()).then_some(task))),
        b"working" => ProgramState::Working,
        b"blocked" => ProgramState::Blocked,
        b"done" => ProgramState::Done,
        b"error" => ProgramState::Error,
        _ => ProgramState::Idle,
    };
    Some(ScanEvent::Status { task, state, info })
}

/// Base64 estándar (con o sin `=` al final). None si no lo es.
fn base64(v: &[u8]) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let v: Vec<u8> = v.iter().copied().filter(|&c| c != b'=').collect();
    let mut out = Vec::with_capacity(v.len() * 3 / 4);
    for chunk in v.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        match chunk.len() {
            4 => out.extend_from_slice(&bytes),
            3 => out.extend_from_slice(&bytes[..2]),
            2 => out.push(bytes[0]),
            _ => return None,
        }
    }
    Some(out)
}

/// `cmd=` va siempre al final y puede contener ';', así que devolvemos el resto desde cada ';'.
fn split_once_each(args: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = vec![0];
    for (i, b) in args.iter().enumerate() {
        if *b == b';' {
            starts.push(i + 1);
        }
    }
    starts.into_iter().map(move |s| &args[s..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> (Vec<u8>, Vec<ScanEvent>) {
        let mut s = Scanner::new();
        let mut out = Vec::new();
        let mut ev = Vec::new();
        for c in chunks {
            s.feed(c, &mut out, &mut ev);
        }
        (out, ev)
    }

    #[test]
    fn passthrough() {
        let input = b"hola \x1b[31mrojo\x1b[0m \x1b]0;titulo\x07 \x1b(B fin \x1bPq#0\x1b\\";
        let (out, ev) = run(&[input]);
        assert_eq!(out, input.to_vec());
        assert!(ev.is_empty());
    }

    #[test]
    fn prompt_and_command() {
        let (out, ev) = run(&[b"\x1b]133;A\x07$ ls\r\n\x1b]133;C;cmd=ls -la; echo hi\x07files\r\n\x1b]133;D;2\x07"]);
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "\x1b]8;id=mt1;midterm:1\x1b\\$ ls\r\n\x1b]8;;\x1b\\files\r\n");
        assert_eq!(
            ev,
            vec![
                ScanEvent::PromptStart(1),
                ScanEvent::CommandStart { id: 1, command: Some("ls -la; echo hi".into()) },
                ScanEvent::CommandEnd { id: 1, exit: Some(2) },
            ]
        );
    }

    #[test]
    fn split_across_chunks() {
        let (out, ev) = run(&[b"x\x1b", b"]13", b"3;A\x1b", b"\\y\x1b[3", b"1m"]);
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "x\x1b]8;id=mt1;midterm:1\x1b\\y\x1b[31m");
        assert_eq!(ev, vec![ScanEvent::PromptStart(1)]);
    }

    #[test]
    fn new_prompt_closes_previous_mark() {
        let (out, _) = run(&[b"\x1b]133;A\x07a\x1b]133;A\x07b"]);
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "\x1b]8;id=mt1;midterm:1\x1b\\a\x1b]8;;\x1b\\\x1b]8;id=mt2;midterm:2\x1b\\b");
    }

    #[test]
    fn input_start_and_private_command() {
        // B fuera de un prompt no cuenta; dentro, apunta al final de lo emitido hasta ahí.
        let (out, ev) = run(&[b"\x1b]133;B\x07\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C;cmd= secreto\x07"]);
        let prompt_end = "\x1b]8;id=mt1;midterm:1\x1b\\$ ".len();
        assert_eq!(String::from_utf8(out).unwrap(), "\x1b]8;id=mt1;midterm:1\x1b\\$ ls\x1b]8;;\x1b\\");
        assert_eq!(
            ev,
            vec![
                ScanEvent::PromptStart(1),
                ScanEvent::InputStart { id: 1, at: prompt_end },
                ScanEvent::CommandStart { id: 1, command: Some("secreto".into()) },
                ScanEvent::Private(1),
            ]
        );
    }

    #[test]
    fn prompt_chips() {
        let (out, _) =
            run(&[b"\x1b]7717;chip=dir\x07x\x1b]133;A\x07 \x1b]7717;chip=git\x07main\x1b]7717;chip=\x07\n$ "]);
        let s = String::from_utf8(out).unwrap();
        assert_eq!(
            s,
            "x\x1b]8;id=mt1;midterm:1\x1b\\ \x1b]8;id=mt1c1;midterm:1:git\x1b\\main\x1b]8;id=mt1;midterm:1\x1b\\\n$ "
        );
        assert_eq!(parse_mark("midterm:1:git"), Some((1, Some("git"))));
        assert_eq!(parse_mark("midterm:12"), Some((12, None)));
        assert_eq!(parse_mark("https://x"), None);
    }

    #[test]
    fn program_status() {
        let (out, ev) = run(&[
            b"a\x1b]7501;?\x1b\\b\x1b]7501;state=working:app=claude-code:msg=TGVlIGZpY2hlcm9z\x07",
            b"\x1b]7501;state=blocked:app=claude-code:id=t1:kind=permission\x07\x1b]7501;state=clear:id=t1\x07",
            b"\x1b]7501;state=done:app=claude-code\x07\x1b]7501;state=clear\x07\x1b]7501;state=paused\x07",
        ]);
        assert_eq!(out, b"ab".to_vec());
        let st = |task: &str, state| ScanEvent::Status { task: task.into(), state, info: StatusInfo::default() };
        let claude = |msg: Option<&str>, kind: Option<&str>| StatusInfo {
            app: Some("claude-code".into()),
            msg: msg.map(str::to_string),
            kind: kind.map(str::to_string),
        };
        assert_eq!(
            ev,
            vec![
                ScanEvent::StatusQuery,
                ScanEvent::Status {
                    task: "".into(),
                    state: ProgramState::Working,
                    info: claude(Some("Lee ficheros"), None)
                },
                ScanEvent::Status {
                    task: "t1".into(),
                    state: ProgramState::Blocked,
                    info: claude(None, Some("permission")),
                },
                ScanEvent::StatusClear(Some("t1".into())),
                ScanEvent::Status { task: "".into(), state: ProgramState::Done, info: claude(None, None) },
                ScanEvent::StatusClear(None),
                st("", ProgramState::Idle),
            ]
        );
    }

    #[test]
    fn base64_messages() {
        assert_eq!(base64(b"TGVlIGZpY2hlcm9z").as_deref(), Some(&b"Lee ficheros"[..]));
        assert_eq!(base64(b"aG9sYQ==").as_deref(), Some(&b"hola"[..]));
        assert_eq!(base64(b"aG9sYQ").as_deref(), Some(&b"hola"[..]));
        assert_eq!(base64(b"no es base64!"), None);
    }

    #[test]
    fn progress_bar() {
        let (out, ev) = run(&[b"\x1b]9;4;3;\x07\x1b]9;4;1;40\x1b\\\x1b]9;4;0;0\x07\x1b]9;4\x07\x1b]9;aviso\x07"]);
        assert_eq!(out, b"\x1b]9;aviso\x07".to_vec());
        assert_eq!(
            ev,
            vec![
                ScanEvent::Progress(true),
                ScanEvent::Progress(true),
                ScanEvent::Progress(false),
                ScanEvent::Progress(false),
            ]
        );
    }

    #[test]
    fn esc_terminated_osc_then_csi() {
        let (out, _) = run(&[b"\x1b]0;t\x1b[1m"]);
        assert_eq!(out, b"\x1b]0;t\x1b\\\x1b[1m".to_vec());
    }
}
