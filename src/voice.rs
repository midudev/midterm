//! Dictado por voz de la pantalla de inicio: el micrófono (`AVAudioEngine`) y el reconocimiento
//! de voz de macOS (`Speech`). Si el idioma lo permite, se reconoce en el propio equipo: sin red,
//! sin mandar el audio a nadie y sin el minuto de límite del servidor.
//!
//! La App tiene como mucho una sesión (`Voice`). Al empezar se piden los permisos que falten (la
//! primera vez pregunta macOS), se abre el micrófono y lo reconocido llega, entero cada vez, como
//! `UserEvent::Voice` en el hilo principal (`Voice::event` dice qué hacer con ello). El nivel del
//! micrófono lo deja el hilo del audio en un atómico que la pantalla lee al dibujar el botón.
//!
//! El reconocedor parte el dictado en frases: tras una pausa, según la versión de macOS, la frase
//! siguiente llega sola o detrás de las anteriores. Las frases cerradas se guardan aparte
//! (`Transcript`) y de cada resultado se quita lo que ya estaba, así no se pierde ni se repite
//! nada. Si la tarea acaba sola (el límite del servidor, un silencio largo), se abre otra con el
//! micrófono en marcha.

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSArray, NSError, NSString};
use winit::event_loop::EventLoopProxy;

use crate::pane::UserEvent;

#[link(name = "Speech", kind = "framework")]
extern "C" {}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

/// Sin texto nuevo durante este tiempo, se deja de escuchar (como el dictado de macOS).
const SILENCE: Duration = Duration::from_secs(20);
/// Lo que se espera al resultado definitivo después de parar; luego vale lo que haya.
const FINISH_WAIT: Duration = Duration::from_millis(1500);
/// Cada cuánto se miran los plazos.
const TICK: Duration = Duration::from_millis(250);

/// `SFSpeechRecognizerAuthorizationStatus` y `AVAuthorizationStatus`.
const SPEECH_AUTHORIZED: isize = 3;
const MIC_AUTHORIZED: isize = 3;
const NOT_DETERMINED: isize = 0;
/// `SFSpeechRecognitionTaskHintDictation`.
const HINT_DICTATION: isize = 1;
/// `AVMediaTypeAudio`.
const MEDIA_AUDIO: &str = "soun";

static GEN: AtomicU64 = AtomicU64::new(1);

/// Trazas del dictado en el banco de pruebas (`MIDTERM_VOICE_LOG`); en la app, nada.
macro_rules! vlog {
    ($($t:tt)*) => {
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_LOG").is_some() {
            eprintln!("voice: {}", format!($($t)*));
        }
    };
}
pub(crate) use vlog;

/// Lo que llega del reconocedor, del audio y de macOS, en el hilo principal.
#[derive(Debug)]
pub enum Event {
    /// macOS ha contestado a una petición de permiso (sea cual sea la respuesta).
    Permission,
    /// Lo oído por la tarea `task`: el texto que da el reconocedor, si es el definitivo y si
    /// cierra una frase.
    Heard { task: u32, text: String, last: bool, closes: bool },
    /// La tarea `task` ha acabado con un error (también si se ha cancelado).
    Failed { task: u32, code: isize, domain: String, message: String },
    /// Toca mirar los plazos.
    Tick,
}

/// Por qué no se puede dictar (o se ha dejado de poder).
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// El binario suelto, sin el Info.plist de Midterm.app: macOS lo cerraría al pedir permiso.
    NotBundled,
    SpeechDenied,
    MicDenied,
    NoMic,
    /// No hay reconocimiento de voz para el idioma, o está desactivado.
    Unavailable,
    Failed(String),
}

impl Problem {
    /// Dónde se arregla, en Ajustes del Sistema.
    pub fn settings_url(&self) -> Option<&'static str> {
        match self {
            Problem::SpeechDenied => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_SpeechRecognition")
            },
            Problem::MicDenied => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Esperando a que macOS dé los permisos.
    Asking,
    Listening,
    /// Ya no se oye; esperando a que el reconocedor dé lo último.
    Finishing,
}

/// Qué tiene que hacer la App tras un evento.
#[derive(Debug, Default, PartialEq)]
pub struct Update {
    /// Todo lo dictado en la sesión hasta ahora (sustituye a lo anterior).
    pub text: Option<String>,
    /// Ha cambiado la fase (para dibujar el botón).
    pub phase: Option<Phase>,
    /// Se ha acabado, con el motivo si ha sido un problema.
    pub end: Option<Option<Problem>>,
}

impl Update {
    fn ended(p: Option<Problem>) -> Update {
        Update { end: Some(p), ..Update::default() }
    }
}

/// Lo dictado: las frases cerradas y la que se está oyendo.
#[derive(Debug, Default)]
struct Transcript {
    done: String,
    partial: String,
    /// Lo que la tarea actual ya ha cerrado, tal como lo dio: si los resultados siguientes lo
    /// repiten delante, se quita.
    task_done: String,
    /// La última frase cerrada y lo que había antes de ella: el resultado definitivo puede
    /// repetirla (o corregirla), y entonces la sustituye.
    last: String,
    before_last: String,
    /// Palabras (en minúsculas) que van con mayúscula aunque sigan a otra frase: nombres.
    keep: Vec<String>,
}

impl Transcript {
    fn with_names(context: &[String]) -> Transcript {
        let keep = context.iter().flat_map(|w| w.split_whitespace()).map(str::to_lowercase).collect();
        Transcript { keep, ..Transcript::default() }
    }

    fn text(&self) -> String {
        self.joined(&self.done, &self.partial)
    }

    /// Un resultado de la tarea. true si cambia el texto.
    fn heard(&mut self, text: &str, closes: bool) -> bool {
        let before = self.text();
        let cumulative = strip_words(text, &self.task_done);
        if !closes {
            self.partial = cumulative.unwrap_or(text).trim().to_string();
        } else if cumulative.is_none() && self.partial.is_empty() && same_start(text, &self.last) {
            // Sin nada oído desde la última frase y empezando igual: es ella otra vez (el
            // resultado definitivo), quizá corregida.
            self.done = self.joined(&self.before_last, text.trim());
            self.last = text.trim().to_string();
        } else {
            let fresh = cumulative.unwrap_or(text).trim();
            if !fresh.is_empty() {
                self.before_last = std::mem::take(&mut self.done);
                self.done = self.joined(&self.before_last, fresh);
                self.last = fresh.to_string();
                self.task_done = if cumulative.is_some() { text.to_string() } else { join(&self.task_done, text) };
            }
            self.partial.clear();
        }
        self.text() != before
    }

    /// La tarea ha acabado: lo que se estaba oyendo se queda y la siguiente empieza de cero.
    fn next_task(&mut self) {
        let p = std::mem::take(&mut self.partial);
        if !p.is_empty() {
            self.before_last = std::mem::take(&mut self.done);
            self.done = self.joined(&self.before_last, &p);
            self.last = p;
        }
        self.task_done.clear();
    }

    /// `a` y luego `b`. Cada frase llega con mayúscula, pero tras una pausa a media frase (sin
    /// punto detrás) sigue la misma: va en minúscula, salvo nombres y siglas.
    fn joined(&self, a: &str, b: &str) -> String {
        let ends_sentence = a.trim_end().ends_with(['.', '!', '?', '…', ':', ';']) || a.ends_with('\n');
        if a.trim().is_empty() || ends_sentence {
            return join(a, b);
        }
        let word: String = b.chars().take_while(|c| c.is_alphanumeric()).collect();
        let mut chars = word.chars();
        let capitalized = chars.next().is_some_and(char::is_uppercase) && chars.all(char::is_lowercase);
        let name = self.keep.contains(&word.to_lowercase()) || word == "I";
        if !capitalized || name {
            return join(a, b);
        }
        let first = b.chars().next().map_or(0, char::len_utf8);
        join(a, &format!("{}{}", b[..first].to_lowercase(), &b[first..]))
    }
}

/// Las dos frases empiezan por la misma palabra.
fn same_start(a: &str, b: &str) -> bool {
    match (words(a).first(), words(b).first()) {
        (Some(x), Some(y)) => x.0 == y.0,
        _ => false,
    }
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (_, true) => a.to_string(),
        (true, false) => b.to_string(),
        _ if a.ends_with(char::is_whitespace) => format!("{a}{b}"),
        _ => format!("{a} {b}"),
    }
}

/// Las palabras de `text` en minúsculas, sin puntuación, con dónde acaba cada una.
fn words(text: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            cur.extend(c.to_lowercase());
        } else if c.is_whitespace() && !cur.is_empty() {
            out.push((std::mem::take(&mut cur), i));
        }
    }
    if !cur.is_empty() {
        out.push((cur, text.len()));
    }
    out
}

/// Si `text` empieza por las palabras de `prefix` (sin mirar mayúsculas ni puntuación), lo que
/// queda detrás. `None` si no (o si `prefix` no tiene palabras).
fn strip_words<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let p = words(prefix);
    if p.is_empty() {
        return None;
    }
    let t = words(text);
    if t.len() < p.len() || t.iter().zip(&p).any(|(a, b)| a.0 != b.0) {
        return None;
    }
    let end = t[p.len() - 1].1;
    // Lo que va pegado a la última palabra (el punto, la coma) es de la frase de antes.
    let rest = &text[end..];
    Some(rest.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

fn class(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

fn nsstring(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Midterm.app explica para qué quiere el micrófono y el reconocimiento de voz. Sin esos textos
/// (el binario suelto), macOS cerraría la app al pedir los permisos.
fn bundled() -> bool {
    // SAFETY: `NSBundle` es seguro desde cualquier hilo; los tipos son los de su cabecera.
    unsafe {
        let Some(cls) = class(c"NSBundle") else { return false };
        let bundle: Option<Retained<AnyObject>> = msg_send![cls, mainBundle];
        let Some(bundle) = bundle else { return false };
        ["NSMicrophoneUsageDescription", "NSSpeechRecognitionUsageDescription"].iter().all(|k| {
            let v: Option<Retained<AnyObject>> = msg_send![&*bundle, objectForInfoDictionaryKey: &*nsstring(k)];
            v.is_some()
        })
    }
}

/// Abre una URL (los Ajustes del Sistema por el permiso que falta).
pub fn open_url(url: &str) {
    // SAFETY: `NSWorkspace` y `NSURL` en el hilo principal, con los tipos de su cabecera.
    unsafe {
        let (Some(ws), Some(nsurl)) = (class(c"NSWorkspace"), class(c"NSURL")) else { return };
        let url: Option<Retained<AnyObject>> = msg_send![nsurl, URLWithString: &*nsstring(url)];
        let ws: Option<Retained<AnyObject>> = msg_send![ws, sharedWorkspace];
        if let (Some(ws), Some(url)) = (ws, url) {
            let _: bool = msg_send![&*ws, openURL: &*url];
        }
    }
}

/// La petición de reconocimiento en curso, compartida con el hilo del audio (que le da el
/// micrófono). Cambia cuando se abre otra tarea.
struct Current(Mutex<Option<Retained<AnyObject>>>);

// SAFETY: `SFSpeechAudioBufferRecognitionRequest` está hecha para recibir audio desde el hilo de la
// escucha del micrófono (`appendAudioPCMBuffer:`) mientras el principal la crea y la cierra; el
// cerrojo ordena el cambio de una petición a otra.
unsafe impl Send for Current {}
unsafe impl Sync for Current {}

pub struct Voice {
    gen: u64,
    /// El panel de la pantalla de inicio que recibe lo dictado.
    pub pane: usize,
    phase: Phase,
    proxy: EventLoopProxy<UserEvent>,
    /// Nivel del micrófono, de 0 a 1 (los bits de un `f32`), suavizado.
    level: Arc<AtomicU32>,
    /// Sigue viva (el hilo de los plazos lo mira).
    alive: Arc<AtomicBool>,
    asked_speech: bool,
    asked_mic: bool,
    /// Palabras que el reconocedor debe esperar (agentes, el proyecto, términos de programación).
    context: Vec<String>,
    recognizer: Option<Retained<AnyObject>>,
    engine: Option<Retained<AnyObject>>,
    /// La petición en curso: el hilo del audio le da el micrófono. Cambia al abrir otra tarea.
    request: Arc<Current>,
    task: Option<Retained<AnyObject>>,
    task_id: u32,
    task_start: Instant,
    /// Tareas seguidas que han fallado nada más empezar (para no abrir otra sin fin).
    quick_fails: u32,
    on_device: bool,
    transcript: Transcript,
    last_change: Instant,
    stop_at: Option<Instant>,
}

impl Voice {
    /// Empieza a escuchar para el panel `pane`. Si faltan permisos los pide y sigue cuando
    /// macOS conteste (`Event::Permission`): la fase es `Asking` hasta entonces.
    pub fn start(pane: usize, proxy: EventLoopProxy<UserEvent>, context: Vec<String>) -> Result<Voice, Problem> {
        #[cfg(feature = "bench")]
        let fake = std::env::var_os("MIDTERM_VOICE_FAKE").is_some();
        #[cfg(not(feature = "bench"))]
        let fake = false;
        if !fake && !bundled() {
            return Err(Problem::NotBundled);
        }
        let now = Instant::now();
        let transcript = Transcript::with_names(&context);
        let mut v = Voice {
            gen: GEN.fetch_add(1, Ordering::Relaxed),
            pane,
            phase: Phase::Asking,
            proxy,
            level: Arc::new(AtomicU32::new(0)),
            alive: Arc::new(AtomicBool::new(true)),
            asked_speech: false,
            asked_mic: false,
            context,
            recognizer: None,
            engine: None,
            request: Arc::new(Current(Mutex::new(None))),
            task: None,
            task_id: 0,
            task_start: now,
            quick_fails: 0,
            on_device: false,
            transcript,
            last_change: now,
            stop_at: None,
        };
        #[cfg(feature = "bench")]
        if fake {
            bench::fake(&mut v);
            v.spawn_ticks();
            return Ok(v);
        }
        v.proceed()?;
        v.spawn_ticks();
        Ok(v)
    }

    pub fn gen(&self) -> u64 {
        self.gen
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// El nivel del micrófono (para la pantalla): los bits de un `f32` de 0 a 1.
    pub fn level(&self) -> Arc<AtomicU32> {
        self.level.clone()
    }

    /// Un evento de esta sesión.
    pub fn event(&mut self, ev: Event) -> Update {
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_LOG").is_some() && !matches!(ev, Event::Tick) {
            eprintln!("voice {:?} {ev:?}", self.phase);
        }
        match ev {
            Event::Permission if self.phase == Phase::Asking => match self.proceed() {
                Ok(()) if self.phase == Phase::Listening => {
                    Update { phase: Some(Phase::Listening), ..Update::default() }
                },
                Ok(()) => Update::default(),
                Err(p) => Update::ended(Some(p)),
            },
            Event::Permission => Update::default(),
            Event::Heard { task, text, last, closes } if task == self.task_id => {
                let mut u = Update::default();
                if self.transcript.heard(&text, closes || last) {
                    self.last_change = Instant::now();
                    u.text = Some(self.transcript.text());
                }
                if !text.trim().is_empty() {
                    self.quick_fails = 0;
                }
                if last {
                    u.end = self.task_over(None);
                }
                u
            },
            Event::Failed { task, code, domain, message } if task == self.task_id => {
                // «No se ha oído nada» no es un fallo: sin hablar, se sigue escuchando o se acaba.
                let silent = (domain == "kAFAssistantErrorDomain" && code == 1110) || code == 301 || code == 216;
                Update { end: self.task_over((!silent).then_some(message)), ..Update::default() }
            },
            Event::Heard { .. } | Event::Failed { .. } => Update::default(),
            Event::Tick => {
                let now = Instant::now();
                match self.phase {
                    Phase::Listening if now.duration_since(self.last_change) >= SILENCE => self.stop(),
                    Phase::Finishing if self.stop_at.is_some_and(|t| now.duration_since(t) >= FINISH_WAIT) => {
                        vlog!("sin resultado definitivo: se acaba con lo que hay");
                        self.teardown();
                        Update::ended(None)
                    },
                    _ => Update::default(),
                }
            },
        }
    }

    /// Deja de oír y espera lo último del reconocedor (`Event::Tick` acaba si tarda).
    pub fn stop(&mut self) -> Update {
        vlog!("parar en {:?}", self.phase);
        match self.phase {
            Phase::Asking => {
                self.teardown();
                Update::ended(None)
            },
            Phase::Listening => {
                self.phase = Phase::Finishing;
                self.stop_at = Some(Instant::now());
                self.stop_audio();
                if let Some(r) = self.request.0.lock().ok().and_then(|g| g.clone()) {
                    // SAFETY: método de `SFSpeechAudioBufferRecognitionRequest`.
                    let _: () = unsafe { msg_send![&*r, endAudio] };
                }
                Update { phase: Some(Phase::Finishing), ..Update::default() }
            },
            Phase::Finishing => Update::default(),
        }
    }

    // ───────────────────────── Permisos y arranque ─────────────────────────

    /// Comprueba los permisos (y pide el primero que falte) y, con los dos, abre el micrófono.
    fn proceed(&mut self) -> Result<(), Problem> {
        let speech = class(c"SFSpeechRecognizer").ok_or(Problem::Unavailable)?;
        let capture = class(c"AVCaptureDevice").ok_or(Problem::NoMic)?;
        // SAFETY: métodos de clase de `SFSpeechRecognizer` y `AVCaptureDevice` con los tipos de
        // sus cabeceras. Las respuestas llegan en otro hilo y solo mandan un evento.
        unsafe {
            let status: isize = msg_send![speech, authorizationStatus];
            vlog!("permiso del reconocimiento de voz: {status}");
            if status != SPEECH_AUTHORIZED {
                if status != NOT_DETERMINED || self.asked_speech {
                    return Err(Problem::SpeechDenied);
                }
                self.asked_speech = true;
                let (proxy, gen) = (self.proxy.clone(), self.gen);
                let done = RcBlock::new(move |_status: isize| {
                    let _ = proxy.send_event(UserEvent::Voice(gen, Event::Permission));
                });
                let _: () = msg_send![speech, requestAuthorization: &*done];
                return Ok(());
            }
            // El banco con audio de un fichero no necesita el micrófono.
            #[cfg(feature = "bench")]
            if std::env::var_os("MIDTERM_VOICE_FILE").is_some() {
                return self.begin();
            }
            let media = nsstring(MEDIA_AUDIO);
            let status: isize = msg_send![capture, authorizationStatusForMediaType: &*media];
            vlog!("permiso del micrófono: {status}");
            if status != MIC_AUTHORIZED {
                if status != NOT_DETERMINED || self.asked_mic {
                    return Err(Problem::MicDenied);
                }
                self.asked_mic = true;
                let (proxy, gen) = (self.proxy.clone(), self.gen);
                let done = RcBlock::new(move |_granted: Bool| {
                    let _ = proxy.send_event(UserEvent::Voice(gen, Event::Permission));
                });
                let _: () = msg_send![capture, requestAccessForMediaType: &*media, completionHandler: &*done];
                return Ok(());
            }
        }
        self.begin()
    }

    /// El reconocedor del primero de los idiomas del sistema (Ajustes › General › Idioma) que
    /// tenga reconocimiento de voz. No vale el de por defecto: sigue al idioma en el que se abre
    /// la app, que no tiene por qué ser el que se habla.
    fn make_recognizer() -> Option<Retained<AnyObject>> {
        let cls = class(c"SFSpeechRecognizer")?;
        let locale_cls = class(c"NSLocale")?;
        // SAFETY: métodos de clase de `SFSpeechRecognizer` y `NSLocale` e inicializadores, con los
        // tipos de sus cabeceras; `initWithLocale:` devuelve nil si el idioma no se reconoce.
        unsafe {
            let preferred: Option<Retained<NSArray<NSString>>> = msg_send![locale_cls, preferredLanguages];
            let preferred: Vec<String> =
                preferred.map(|l| l.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
            let set: Option<Retained<AnyObject>> = msg_send![cls, supportedLocales];
            let all: Option<Retained<NSArray<AnyObject>>> = set.and_then(|s| msg_send![&*s, allObjects]);
            let supported: Vec<String> = all
                .map(|l| {
                    l.iter()
                        .filter_map(|loc| {
                            let id: Option<Retained<NSString>> = msg_send![&*loc, localeIdentifier];
                            id.map(|s| s.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let id = choose_locale(&preferred, &supported);
            vlog!("idioma del dictado: {id} (preferidos {preferred:?})");
            let locale: Option<Retained<AnyObject>> =
                msg_send![locale_cls, localeWithLocaleIdentifier: &*nsstring(&id)];
            let a: Allocated<AnyObject> = msg_send![cls, alloc];
            let r: Option<Retained<AnyObject>> = msg_send![a, initWithLocale: &*locale?];
            r.or_else(|| msg_send![cls, new])
        }
    }

    /// Prepara el reconocedor y abre el micrófono (con la primera tarea).
    fn begin(&mut self) -> Result<(), Problem> {
        let recognizer = Self::make_recognizer().ok_or(Problem::Unavailable)?;
        // SAFETY: métodos de `SFSpeechRecognizer` y `NSOperationQueue` con los tipos de sus
        // cabeceras.
        unsafe {
            let available: bool = msg_send![&*recognizer, isAvailable];
            if !available {
                return Err(Problem::Unavailable);
            }
            self.on_device = msg_send![&*recognizer, supportsOnDeviceRecognition];
            vlog!("reconocedor listo; en el equipo: {}", self.on_device);
            // Las respuestas, en el hilo principal (el del bucle de eventos).
            if let Some(q) = class(c"NSOperationQueue") {
                let main: Option<Retained<AnyObject>> = msg_send![q, mainQueue];
                if let Some(main) = main {
                    let _: () = msg_send![&*recognizer, setQueue: &*main];
                }
            }
        }
        self.recognizer = Some(recognizer);
        #[cfg(feature = "bench")]
        if let Some(path) = std::env::var_os("MIDTERM_VOICE_FILE") {
            bench::from_file(self, path.into())?;
            self.phase = Phase::Listening;
            self.last_change = Instant::now();
            return Ok(());
        }
        if let Err(p) = self.open_mic() {
            self.teardown();
            return Err(p);
        }
        self.phase = Phase::Listening;
        self.last_change = Instant::now();
        Ok(())
    }

    /// El micrófono: una escucha en la entrada del sistema que pasa el audio a la petición en
    /// curso. Con varios canales (las interfaces de audio dan 2, 4, 10…), solo el que tiene la
    /// voz, en mono: el reconocedor no sabe cuál es.
    fn open_mic(&mut self) -> Result<(), Problem> {
        // SAFETY: métodos de `AVAudioEngine`, `AVAudioInputNode`, `AVAudioFormat` y
        // `AVAudioPCMBuffer` con los tipos de sus cabeceras. El bloque de la escucha corre en el
        // hilo del audio: solo lee el búfer que le dan, hace uno nuevo, toca la petición (hecha
        // para eso, bajo el cerrojo) y los atómicos.
        unsafe {
            let engine: Option<Retained<AnyObject>> = msg_send![class(c"AVAudioEngine").ok_or(Problem::NoMic)?, new];
            let engine = engine.ok_or(Problem::NoMic)?;
            let input: Option<Retained<AnyObject>> = msg_send![&*engine, inputNode];
            let input = input.ok_or(Problem::NoMic)?;
            // Sin micrófono el formato viene vacío, y poner la escucha con él lanzaría una
            // excepción de Objective-C (que aquí cerraría la app).
            let mut channels: u32 = 0;
            let mut rate: f64 = 0.0;
            for f in [msg_send![&*input, inputFormatForBus: 0usize], msg_send![&*input, outputFormatForBus: 0usize]] {
                let f: Option<Retained<AnyObject>> = f;
                let f = f.ok_or(Problem::NoMic)?;
                rate = msg_send![&*f, sampleRate];
                channels = msg_send![&*f, channelCount];
                if rate <= 0.0 || channels == 0 {
                    return Err(Problem::NoMic);
                }
            }
            vlog!("micrófono: {channels} canales a {rate} Hz");
            let mono = if channels > 1 { mono_format(rate) } else { None };
            let pcm = class(c"AVAudioPCMBuffer").ok_or(Problem::NoMic)?;
            let (request, level) = (self.request.clone(), self.level.clone());
            let chosen = AtomicUsize::new(0);
            let tap = RcBlock::new(move |buffer: *mut AnyObject, _when: *mut AnyObject| {
                let Some(buffer) = buffer.as_ref() else { return };
                let n: u32 = msg_send![buffer, frameLength];
                let data: *const *mut f32 = msg_send![buffer, floatChannelData];
                if n == 0 || data.is_null() {
                    return;
                }
                let (n, chans) = (n as usize, channels as usize);
                // Intercalado: todo en el primer puntero, un canal tras otro.
                let stride: usize = msg_send![buffer, stride];
                let at = |c: usize, i: usize| -> f32 {
                    if stride > 1 {
                        *(*data).add(i * stride + c)
                    } else {
                        *(*data.add(c)).add(i)
                    }
                };
                let power: Vec<f32> =
                    (0..chans).map(|c| (0..n).map(|i| at(c, i).powi(2)).sum::<f32>() / n as f32).collect();
                let c = pick_channel(&power, chosen.load(Ordering::Relaxed));
                if chosen.swap(c, Ordering::Relaxed) != c {
                    vlog!("canal con voz: {c} ({:.0} dB)", 10.0 * power[c].max(1e-10).log10());
                }
                let feed: Option<Retained<AnyObject>> = mono.as_ref().and_then(|fmt| {
                    let a: Allocated<AnyObject> = msg_send![pcm, alloc];
                    let out: Option<Retained<AnyObject>> =
                        msg_send![a, initWithPCMFormat: &**fmt, frameCapacity: n as u32];
                    let out = out?;
                    let dst: *const *mut f32 = msg_send![&*out, floatChannelData];
                    if dst.is_null() || (*dst).is_null() {
                        return None;
                    }
                    for i in 0..n {
                        *(*dst).add(i) = at(c, i);
                    }
                    let _: () = msg_send![&*out, setFrameLength: n as u32];
                    Some(out)
                });
                if let Ok(r) = request.0.lock() {
                    if let Some(r) = r.as_ref() {
                        let b: &AnyObject = feed.as_deref().unwrap_or(buffer);
                        let _: () = msg_send![&**r, appendAudioPCMBuffer: b];
                    }
                }
                meter(&level, loudness(power[c]));
            });
            let none: Option<&AnyObject> = None;
            let _: () = msg_send![&*input, installTapOnBus: 0usize, bufferSize: 1024u32, format: none, block: &*tap];
            let _: () = msg_send![&*engine, prepare];
            // Desde aquí `stop_audio` quita la escucha y para el motor.
            self.engine = Some(engine);
            self.open_task()?;
            let engine = self.engine.clone().ok_or(Problem::NoMic)?;
            let started: Result<(), Retained<NSError>> = msg_send![&*engine, startAndReturnError: _];
            if let Err(e) = started {
                return Err(Problem::Failed(e.localizedDescription().to_string()));
            }
        }
        Ok(())
    }

    /// Una petición nueva para el micrófono y su tarea de reconocimiento.
    fn open_task(&mut self) -> Result<(), Problem> {
        let recognizer = self.recognizer.clone().ok_or(Problem::Unavailable)?;
        let cls = class(c"SFSpeechAudioBufferRecognitionRequest").ok_or(Problem::Unavailable)?;
        self.task_id += 1;
        self.task_start = Instant::now();
        let (proxy, gen, task) = (self.proxy.clone(), self.gen, self.task_id);
        // SAFETY: métodos de `SFSpeechAudioBufferRecognitionRequest`, `SFSpeechRecognizer`,
        // `SFSpeechRecognitionResult` y `SFTranscription` con los tipos de sus cabeceras. El
        // bloque corre en la cola principal y solo manda eventos.
        unsafe {
            let request: Option<Retained<AnyObject>> = msg_send![cls, new];
            let request = request.ok_or(Problem::Unavailable)?;
            let _: () = msg_send![&*request, setShouldReportPartialResults: true];
            let _: () = msg_send![&*request, setTaskHint: HINT_DICTATION];
            let _: () = msg_send![&*request, setAddsPunctuation: true];
            if self.on_device {
                let _: () = msg_send![&*request, setRequiresOnDeviceRecognition: true];
            }
            if !self.context.is_empty() {
                let words: Vec<Retained<NSString>> = self.context.iter().map(|w| nsstring(w)).collect();
                let list = NSArray::from_retained_slice(&words);
                let _: () = msg_send![&*request, setContextualStrings: &*list];
            }
            let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                if let Some(r) = result.as_ref() {
                    let best: Option<Retained<AnyObject>> = msg_send![r, bestTranscription];
                    let text: Option<Retained<NSString>> = best.and_then(|b| msg_send![&*b, formattedString]);
                    let last: bool = msg_send![r, isFinal];
                    // Con los datos de la frase (duración, ritmo…) es que el reconocedor la ha cerrado.
                    let meta: Option<Retained<AnyObject>> = msg_send![r, speechRecognitionMetadata];
                    let text = text.map(|t| t.to_string()).unwrap_or_default();
                    let ev = Event::Heard { task, text, last, closes: meta.is_some() };
                    let _ = proxy.send_event(UserEvent::Voice(gen, ev));
                }
                if let Some(e) = error.as_ref() {
                    let e: &NSError = &*(e as *const AnyObject).cast::<NSError>();
                    let ev = Event::Failed {
                        task,
                        code: e.code(),
                        domain: e.domain().to_string(),
                        message: e.localizedDescription().to_string(),
                    };
                    let _ = proxy.send_event(UserEvent::Voice(gen, ev));
                }
            });
            let t: Option<Retained<AnyObject>> =
                msg_send![&*recognizer, recognitionTaskWithRequest: &*request, resultHandler: &*handler];
            if let Ok(mut r) = self.request.0.lock() {
                *r = Some(request);
            }
            self.task = Some(t.ok_or(Problem::Unavailable)?);
        }
        Ok(())
    }

    /// La tarea ha acabado (con lo último o con un error). Escuchando, se abre otra; si no, se
    /// acaba la sesión. Devuelve `Some` si se acaba.
    fn task_over(&mut self, error: Option<String>) -> Option<Option<Problem>> {
        self.transcript.next_task();
        self.task = None;
        if self.phase != Phase::Listening {
            self.teardown();
            return Some(None);
        }
        // Una tarea que falla nada más abrirse, dos veces seguidas, no se va a arreglar sola.
        if self.task_start.elapsed() < Duration::from_secs(1) {
            self.quick_fails += 1;
        }
        if self.quick_fails >= 2 {
            self.teardown();
            return Some(error.map(Problem::Failed));
        }
        match self.open_task() {
            Ok(()) => None,
            Err(p) => {
                self.teardown();
                Some(Some(p))
            },
        }
    }

    /// Plazos (silencio, espera al final): un evento cada `TICK` mientras dure la sesión.
    fn spawn_ticks(&self) {
        let (proxy, gen, alive) = (self.proxy.clone(), self.gen, self.alive.clone());
        let _ = std::thread::Builder::new().name("voice-tick".into()).spawn(move || {
            while alive.load(Ordering::Relaxed) {
                std::thread::sleep(TICK);
                if !alive.load(Ordering::Relaxed) || proxy.send_event(UserEvent::Voice(gen, Event::Tick)).is_err() {
                    break;
                }
            }
        });
    }

    fn stop_audio(&mut self) {
        if let Some(engine) = self.engine.take() {
            // SAFETY: métodos de `AVAudioEngine` y `AVAudioNode`.
            unsafe {
                let input: Option<Retained<AnyObject>> = msg_send![&*engine, inputNode];
                if let Some(input) = input {
                    let _: () = msg_send![&*input, removeTapOnBus: 0usize];
                }
                let _: () = msg_send![&*engine, stop];
            }
        }
        self.level.store(0, Ordering::Relaxed);
    }

    /// Cierra todo: micrófono, tarea y plazos. Lo que llegue después se ignora (otra `gen`).
    fn teardown(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        self.stop_audio();
        if let Ok(mut r) = self.request.0.lock() {
            if let Some(r) = r.take() {
                // SAFETY: método de `SFSpeechAudioBufferRecognitionRequest`.
                let _: () = unsafe { msg_send![&*r, endAudio] };
            }
        }
        if let Some(t) = self.task.take() {
            // SAFETY: método de `SFSpeechRecognitionTask`.
            let _: () = unsafe { msg_send![&*t, cancel] };
        }
        self.recognizer = None;
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Cuánto suena un trozo de audio por su potencia media (la media de los cuadrados), de 0
/// (silencio) a 1 (voz alta): de −55 dB a −15 dB.
fn loudness(power: f32) -> f32 {
    let db = 10.0 * power.max(1e-10).log10();
    ((db + 55.0) / 40.0).clamp(0.0, 1.0)
}

/// Lleva el nivel hacia `target` como un vúmetro: sube enseguida y baja despacio.
fn meter(level: &AtomicU32, target: f32) {
    let old = f32::from_bits(level.load(Ordering::Relaxed));
    let new = if target > old { old + (target - old) * 0.6 } else { old + (target - old) * 0.12 };
    level.store(new.to_bits(), Ordering::Relaxed);
}

/// El canal con la voz: el que más suena, sin saltar de uno a otro por poco (el de ahora se
/// queda mientras otro no suene 6 dB más).
fn pick_channel(power: &[f32], current: usize) -> usize {
    let best = (0..power.len()).max_by(|&a, &b| power[a].total_cmp(&power[b])).unwrap_or(0);
    match power.get(current) {
        Some(&p) if power[best] <= p * 4.0 => current,
        _ => best,
    }
}

/// Formato de un canal (flotante, sin intercalar) a la frecuencia `rate`.
fn mono_format(rate: f64) -> Option<Retained<AnyObject>> {
    // SAFETY: inicializador de `AVAudioFormat` con los tipos de su cabecera.
    unsafe {
        let a: Allocated<AnyObject> = msg_send![class(c"AVAudioFormat")?, alloc];
        msg_send![a, initStandardFormatWithSampleRate: rate, channels: 1u32]
    }
}

/// El idioma para dictar: el primero de los preferidos que se reconozca, tal cual o en otra
/// variante (`es-419` → `es-MX`), y si no, inglés.
fn choose_locale(preferred: &[String], supported: &[String]) -> String {
    let norm = |s: &str| s.replace('_', "-").to_lowercase();
    let lang = |s: &str| norm(s).split('-').next().unwrap_or("").to_string();
    let mut supported: Vec<&String> = supported.iter().collect();
    crate::sort::ascending(&mut supported);
    for p in preferred {
        if let Some(s) = supported.iter().find(|s| norm(s) == norm(p)) {
            return s.replace('_', "-");
        }
        if let Some(s) = supported.iter().find(|s| lang(s) == lang(p)) {
            return s.replace('_', "-");
        }
    }
    "en-US".into()
}

/// Palabras que conviene que el reconocedor espere: los agentes, el proyecto y términos de
/// programación que dichos en español saldrían mal escritos.
pub fn context_words(project: Option<&str>) -> Vec<String> {
    const WORDS: &[&str] = &[
        "Claude",
        "Claude Code",
        "Codex",
        "Gemini",
        "Grok",
        "Copilot",
        "Cursor",
        "OpenCode",
        "Junie",
        "Antigravity",
        "commit",
        "pull request",
        "merge",
        "rebase",
        "branch",
        "README",
        "refactor",
        "endpoint",
        "API",
        "frontend",
        "backend",
        "deploy",
        "bug",
        "tests",
        "TypeScript",
        "JavaScript",
        "React",
        "Rust",
        "Python",
        "Node",
        "npm",
        "pnpm",
        "JSON",
        "CSS",
        "HTML",
        "CLI",
        "macOS",
        "Midterm",
    ];
    let mut out: Vec<String> = WORDS.iter().map(|w| w.to_string()).collect();
    if let Some(p) = project.map(str::trim).filter(|p| !p.is_empty()) {
        out.push(p.to_string());
        // `mi-proyecto` también como «mi proyecto», que es como se dice.
        let spoken = p.replace(['-', '_', '.'], " ");
        if spoken != p {
            out.push(spoken);
        }
    }
    out
}

/// Fuentes de prueba para el banco (scripts/bench), en vez del micrófono:
/// - `MIDTERM_VOICE_FAKE=N`: sin permisos ni reconocedor, las N primeras frases de un guion y un
///   nivel que sube y baja (sin N, todas). Para ver el botón y el texto.
/// - `MIDTERM_VOICE_FILE=ruta`: el reconocedor de verdad con el audio de un fichero, a su ritmo
///   (como si se hablara). Necesita el permiso del reconocimiento de voz, no el del micrófono.
#[cfg(feature = "bench")]
mod bench {
    use super::*;

    const SCRIPT: &[(&str, bool)] = &[
        ("Arregla", false),
        ("Arregla el bug", false),
        ("Arregla el bug del login.", true),
        ("Y añade", false),
        ("Y añade tests para", false),
        ("Y añade tests para el formulario.", true),
    ];

    pub(super) fn fake(v: &mut Voice) {
        v.phase = Phase::Listening;
        v.task_id = 1;
        let steps: usize =
            std::env::var("MIDTERM_VOICE_FAKE").ok().and_then(|n| n.parse().ok()).unwrap_or(SCRIPT.len());
        let (proxy, gen, level, alive) = (v.proxy.clone(), v.gen, v.level.clone(), v.alive.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut sent = 0;
            while alive.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
                let t = start.elapsed().as_secs_f32();
                meter(&level, (0.55 + 0.45 * (t * 7.0).sin() * (t * 1.3).sin()).clamp(0.0, 1.0));
                if sent < steps.min(SCRIPT.len()) && t >= 0.5 + sent as f32 * 0.6 {
                    let (text, closes) = SCRIPT[sent];
                    let ev = Event::Heard { task: 1, text: text.into(), last: false, closes };
                    let _ = proxy.send_event(UserEvent::Voice(gen, ev));
                    sent += 1;
                }
            }
        });
    }

    /// El audio de `path` (cualquier formato que lea `AVAudioFile`) para la petición en curso,
    /// en trozos de 1024 muestras al ritmo real. Luego, silencio.
    pub(super) fn from_file(v: &mut Voice, path: std::path::PathBuf) -> Result<(), Problem> {
        v.open_task()?;
        let request = v.request.clone();
        let (level, alive) = (v.level.clone(), v.alive.clone());
        std::thread::spawn(move || {
            // SAFETY: métodos de `NSURL`, `AVAudioFile` y `AVAudioPCMBuffer` con los tipos de
            // sus cabeceras; los objetos se hacen y se usan en este hilo.
            unsafe {
                let Some(path) = path.to_str() else { return };
                let url: Option<Retained<AnyObject>> =
                    msg_send![class(c"NSURL").unwrap(), fileURLWithPath: &*nsstring(path)];
                let a: Allocated<AnyObject> = msg_send![class(c"AVAudioFile").unwrap(), alloc];
                let file: Result<Retained<AnyObject>, Retained<NSError>> =
                    msg_send![a, initForReading: &*url.unwrap(), error: _];
                let file = match file {
                    Ok(f) => f,
                    Err(e) => {
                        eprintln!("voice: no se puede leer {path}: {}", e.localizedDescription());
                        return;
                    },
                };
                let format: Retained<AnyObject> = msg_send![&*file, processingFormat];
                let rate: f64 = msg_send![&*format, sampleRate];
                let pcm = class(c"AVAudioPCMBuffer").unwrap();
                let mut eof = false;
                while alive.load(Ordering::Relaxed) {
                    let a: Allocated<AnyObject> = msg_send![pcm, alloc];
                    let buf: Option<Retained<AnyObject>> =
                        msg_send![a, initWithPCMFormat: &*format, frameCapacity: 1024u32];
                    let Some(buf) = buf else { return };
                    if !eof {
                        let read: Result<(), Retained<NSError>> = msg_send![&*file, readIntoBuffer: &*buf, error: _];
                        let n: u32 = msg_send![&*buf, frameLength];
                        eof = read.is_err() || n == 0;
                    }
                    if eof {
                        // Silencio: el reconocedor sigue esperando, como con el micrófono.
                        let _: () = msg_send![&*buf, setFrameLength: 1024u32];
                        let data: *const *mut f32 = msg_send![&*buf, floatChannelData];
                        std::ptr::write_bytes(*data, 0, 1024);
                    }
                    let n: u32 = msg_send![&*buf, frameLength];
                    let data: *const *mut f32 = msg_send![&*buf, floatChannelData];
                    let samples = std::slice::from_raw_parts(*data, n as usize);
                    let power = samples.iter().map(|s| s * s).sum::<f32>() / n.max(1) as f32;
                    meter(&level, loudness(power));
                    if let Ok(r) = request.0.lock() {
                        if let Some(r) = r.as_ref() {
                            let _: () = msg_send![&**r, appendAudioPCMBuffer: &*buf];
                        }
                    }
                    std::thread::sleep(Duration::from_secs_f64(f64::from(n) / rate));
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_repeated_sentences() {
        assert_eq!(strip_words("Hola, qué tal. Bien", "Hola, qué tal."), Some("Bien"));
        // Sin mirar mayúsculas ni puntuación.
        assert_eq!(strip_words("hola que tal y tú", "Hola, ¿qué tal?"), None);
        assert_eq!(strip_words("Hola qué tal y tú", "Hola, qué tal"), Some("y tú"));
        assert_eq!(strip_words("Otra cosa", "Hola"), None);
        assert_eq!(strip_words("Hola", ""), None);
        assert_eq!(strip_words("Hola", "Hola."), Some(""));
    }

    #[test]
    fn sentences_reset_after_a_pause() {
        // macOS 27 empieza de cero tras la pausa y, al parar, repite la última frase.
        let mut t = Transcript::default();
        assert!(t.heard("Arregla", false));
        assert!(t.heard("Arregla el login.", true));
        assert!(t.heard("Y añade", false));
        assert!(t.heard("Y añade tests.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        assert!(!t.heard("Y añade tests.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        // Repetida y corregida, la sustituye.
        assert!(t.heard("Y añade tests e2e.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests e2e.");
    }

    #[test]
    fn a_pause_mid_sentence_continues_it() {
        // Lo que dio el reconocedor de verdad (sin puntos): la frase sigue en minúscula.
        let mut t = Transcript::with_names(&context_words(Some("midterm")));
        t.heard("Arregla el bug del login", false);
        t.heard("Arregla el bug del login", true);
        t.heard("Y añade test para el formulario", false);
        assert_eq!(t.text(), "Arregla el bug del login y añade test para el formulario");
        t.heard("Y añade test para el formulario de registro", true);
        t.heard("Y añade test para el formulario de registro", true);
        assert_eq!(t.text(), "Arregla el bug del login y añade test para el formulario de registro");
        // Nombres y siglas se quedan como están.
        t.heard("Claude revisa el README", true);
        t.heard("API nueva", true);
        assert_eq!(
            t.text(),
            "Arregla el bug del login y añade test para el formulario de registro Claude revisa el README API nueva"
        );
    }

    #[test]
    fn a_new_sentence_that_starts_alike_is_not_a_repeat() {
        let mut t = Transcript::default();
        t.heard("Añade tests.", true);
        t.heard("Añade", false);
        t.heard("Añade docs.", true);
        assert_eq!(t.text(), "Añade tests. Añade docs.");
    }

    #[test]
    fn sentences_accumulate_after_a_pause() {
        // macOS que repite delante las frases ya cerradas.
        let mut t = Transcript::default();
        t.heard("Arregla el login.", true);
        t.heard("Arregla el login. Y añade", false);
        assert_eq!(t.text(), "Arregla el login. Y añade");
        t.heard("Arregla el login. Y añade tests.", true);
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        t.heard("Arregla el login. Y añade tests. Gracias", false);
        assert_eq!(t.text(), "Arregla el login. Y añade tests. Gracias");
        // El definitivo, con todo: solo cuenta lo que faltaba.
        t.heard("Arregla el login. Y añade tests. Gracias.", true);
        assert_eq!(t.text(), "Arregla el login. Y añade tests. Gracias.");
        assert!(!t.heard("Arregla el login. Y añade tests. Gracias.", true));
    }

    #[test]
    fn a_new_task_keeps_what_was_heard() {
        let mut t = Transcript::default();
        t.heard("Primera parte", false);
        t.next_task();
        // La tarea nueva empieza de cero: lo de antes se queda.
        t.heard("segunda", false);
        assert_eq!(t.text(), "Primera parte segunda");
        // Revisiones de la frase en curso: sustituyen, no se suman.
        t.heard("segunda parte", false);
        assert_eq!(t.text(), "Primera parte segunda parte");
        assert!(!t.heard("segunda parte", false));
    }

    #[test]
    fn loudness_scale() {
        assert_eq!(loudness(0.0), 0.0);
        let quiet = loudness(0.003f32.powi(2));
        let loud = loudness(0.2f32.powi(2));
        assert!(quiet < 0.2 && loud > 0.8, "{quiet} {loud}");
    }

    #[test]
    fn picks_the_channel_with_the_voice() {
        // El micrófono en el tercer canal de una interfaz; los demás, en silencio.
        assert_eq!(pick_channel(&[0.0, 0.0, 0.01, 0.0], 0), 2);
        // Dos canales casi iguales (la mezcla estéreo): no se salta de uno a otro.
        assert_eq!(pick_channel(&[0.010, 0.012], 0), 0);
        assert_eq!(pick_channel(&[0.010, 0.050], 0), 1);
        assert_eq!(pick_channel(&[], 3), 0);
    }

    #[test]
    fn dictates_in_the_first_preferred_language() {
        let supported: Vec<String> = ["en-US", "en_GB", "es-ES", "es-MX", "fr-FR"].map(String::from).to_vec();
        let pick = |p: &[&str]| choose_locale(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &supported);
        assert_eq!(pick(&["es-ES", "en-US"]), "es-ES");
        assert_eq!(pick(&["en-GB"]), "en-GB");
        // Otra variante del mismo idioma antes que otro idioma.
        assert_eq!(pick(&["es-419", "en-US"]), "es-ES");
        assert_eq!(pick(&["xx-YY", "fr"]), "fr-FR");
        assert_eq!(pick(&[]), "en-US");
    }

    #[test]
    fn context_has_the_project_as_spoken() {
        let w = context_words(Some("mi-proyecto"));
        assert!(w.contains(&"mi-proyecto".to_string()) && w.contains(&"mi proyecto".to_string()));
        assert!(w.contains(&"Claude Code".to_string()));
    }
}
