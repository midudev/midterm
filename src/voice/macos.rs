//! macOS: microphone capture and system speech recognition (`ffi::speech`).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ffi::speech::Recognized;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSBundle, NSString, NSURL};
use winit::event_loop::EventLoopProxy;

use super::{Event, Phase, Problem, Update};
use crate::pane::UserEvent;

/// Dictation is available: the microphone button is shown on the home screen.
pub const AVAILABLE: bool = true;

/// Stop listening after this long with no new text (like macOS Dictation).
const SILENCE: Duration = Duration::from_secs(20);
/// How long to wait for the final result after stopping; after that, keep what we have.
const FINISH_WAIT: Duration = Duration::from_millis(1500);
/// How often deadlines are checked.
const TICK: Duration = Duration::from_millis(250);

/// `SFSpeechRecognizerAuthorizationStatus` and `AVAuthorizationStatus`.
const SPEECH_AUTHORIZED: isize = 3;
const MIC_AUTHORIZED: isize = 3;
const NOT_DETERMINED: isize = 0;

static GEN: AtomicU64 = AtomicU64::new(1);

/// Dictated text: finalized phrases and the one currently being heard.
#[derive(Debug, Default)]
struct Transcript {
    done: String,
    partial: String,
    /// What the current task has already finalized, verbatim: if subsequent results repeat it at
    /// the front, it is stripped.
    task_done: String,
    /// The last finalized phrase and what preceded it: the final result may repeat (or correct)
    /// it, replacing it in place.
    last: String,
    before_last: String,
    /// Lowercased words that keep their capitalization even after another phrase: proper names.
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

    /// A result from the task. Returns `true` if the text changed.
    fn heard(&mut self, text: &str, closes: bool) -> bool {
        let before = self.text();
        let cumulative = strip_words(text, &self.task_done);
        if !closes {
            self.partial = cumulative.unwrap_or(text).trim().to_string();
        } else if cumulative.is_none() && self.partial.is_empty() && same_start(text, &self.last) {
            // Nothing heard since the last phrase and same opening word: it is the same phrase
            // again (the final result), possibly corrected.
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

    /// The task ended: keep what was being heard and start the next task fresh.
    fn next_task(&mut self) {
        let p = std::mem::take(&mut self.partial);
        if !p.is_empty() {
            self.before_last = std::mem::take(&mut self.done);
            self.done = self.joined(&self.before_last, &p);
            self.last = p;
        }
        self.task_done.clear();
    }

    /// `a` followed by `b`. Each phrase arrives capitalized, but after a mid-sentence pause (no
    /// trailing punctuation) it continues the same sentence: lowercased, except names and acronyms.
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

/// Both phrases start with the same word.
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

/// Words in `text` lowercased, without punctuation, with each word's end byte offset.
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

/// If `text` starts with the words of `prefix` (ignoring case and punctuation), return what
/// follows. `None` if it does not match (or if `prefix` has no words).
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
    // Punctuation attached to the last word (period, comma) belongs to the previous phrase.
    let rest = &text[end..];
    Some(rest.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

/// Midterm.app explains why it needs the microphone and speech recognition. Without those strings
/// (standalone binary), macOS would terminate the app on permission request.
fn bundled() -> bool {
    let bundle = NSBundle::mainBundle();
    ["NSMicrophoneUsageDescription", "NSSpeechRecognitionUsageDescription"]
        .iter()
        .all(|k| bundle.objectForInfoDictionaryKey(&NSString::from_str(k)).is_some())
}

/// Opens a URL (System Settings for the missing permission).
pub fn open_url(url: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub struct Voice {
    gen: u64,
    /// The home screen pane receiving dictated text.
    pub pane: usize,
    phase: Phase,
    proxy: EventLoopProxy<UserEvent>,
    /// Microphone level from 0 to 1 (`f32` bits), smoothed.
    level: Arc<AtomicU32>,
    /// Still alive (checked by the deadline timer thread).
    alive: Arc<AtomicBool>,
    asked_speech: bool,
    asked_mic: bool,
    /// Words the recognizer should expect (agents, the project, programming terms).
    context: Vec<String>,
    recognizer: Option<ffi::speech::Recognizer>,
    engine: Option<ffi::speech::Mic>,
    /// Active request: fed by the audio thread. Replaced when opening a new task.
    request: Arc<ffi::speech::Feed>,
    task: Option<ffi::speech::Task>,
    task_id: u32,
    task_start: Instant,
    /// Consecutive tasks that failed right after starting (to avoid an endless restart loop).
    quick_fails: u32,
    on_device: bool,
    transcript: Transcript,
    last_change: Instant,
    stop_at: Option<Instant>,
}

impl Voice {
    /// Starts listening for `pane`. Requests any missing permissions and continues once macOS
    /// answers (`Event::Permission`): stays in `Phase::Asking` until then.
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
            request: Arc::new(ffi::speech::Feed::default()),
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

    /// Microphone level (for the UI): `f32` bits from 0 to 1.
    pub fn level(&self) -> Arc<AtomicU32> {
        self.level.clone()
    }

    /// Handles an event for this session.
    pub fn event(&mut self, ev: Event) -> Update {
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_LOG").is_some() && !matches!(ev, Event::Tick) {
            elog!("voice {:?} {ev:?}", self.phase);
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
                    vlog!("texto: {}", self.transcript.text());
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
                // "No speech detected" is not a failure: keep listening or finish cleanly.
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

    /// Stops listening and waits for the recognizer's final result (`Event::Tick` finishes on timeout).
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
                self.request.end_audio();
                Update { phase: Some(Phase::Finishing), ..Update::default() }
            },
            Phase::Finishing => Update::default(),
        }
    }

    // ───────────────────────── Permissions and startup ─────────────────────────

    /// Checks permissions (requesting the first missing one) and opens the microphone once both are granted.
    fn proceed(&mut self) -> Result<(), Problem> {
        // Replies arrive on another thread and only post an event.
        let status = ffi::speech::speech_permission().ok_or(Problem::Unavailable)?;
        vlog!("permiso del reconocimiento de voz: {status}");
        if status != SPEECH_AUTHORIZED {
            if status != NOT_DETERMINED || self.asked_speech {
                return Err(Problem::SpeechDenied);
            }
            self.asked_speech = true;
            let (proxy, gen) = (self.proxy.clone(), self.gen);
            ffi::speech::ask_speech_permission(move || {
                let _ = proxy.send_event(UserEvent::Voice(gen, Event::Permission));
            });
            return Ok(());
        }
        // Test bench fed from an audio file does not need the microphone.
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_FILE").is_some() {
            return self.begin();
        }
        let status = ffi::speech::mic_permission().ok_or(Problem::NoMic)?;
        vlog!("permiso del micrófono: {status}");
        if status != MIC_AUTHORIZED {
            if status != NOT_DETERMINED || self.asked_mic {
                return Err(Problem::MicDenied);
            }
            self.asked_mic = true;
            let (proxy, gen) = (self.proxy.clone(), self.gen);
            ffi::speech::ask_mic_permission(move || {
                let _ = proxy.send_event(UserEvent::Voice(gen, Event::Permission));
            });
            return Ok(());
        }
        self.begin()
    }

    /// Recognizer for the first system language (Settings › General › Language) that supports
    /// speech recognition. The default recognizer will not do: it follows the app's launch
    /// language, which may not be the language being spoken.
    fn make_recognizer() -> Option<ffi::speech::Recognizer> {
        let preferred = ffi::speech::preferred_languages();
        let id = choose_locale(&preferred, &ffi::speech::supported_locales());
        vlog!("idioma del dictado: {id} (preferidos {preferred:?})");
        ffi::speech::Recognizer::new(&id)
    }

    /// Prepares the recognizer and opens the microphone (with the first task).
    fn begin(&mut self) -> Result<(), Problem> {
        let recognizer = Self::make_recognizer().ok_or(Problem::Unavailable)?;
        if !recognizer.available() {
            return Err(Problem::Unavailable);
        }
        self.on_device = recognizer.on_device();
        vlog!("reconocedor listo; en el equipo: {}", self.on_device);
        // Deliver callbacks on the main thread (the event loop thread).
        recognizer.answer_on_main();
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

    /// Microphone capture: listens on the system input and forwards audio to the active request.
    /// With multiple channels (audio interfaces provide 2, 4, 10…), only the channel with voice is
    /// sent in mono: the recognizer does not know which one it is.
    fn open_mic(&mut self) -> Result<(), Problem> {
        let (mic, channels, rate) = ffi::speech::Mic::open().ok_or(Problem::NoMic)?;
        vlog!("micrófono: {channels} canales a {rate} Hz");
        let level = self.level.clone();
        let chosen = AtomicUsize::new(0);
        // On the audio thread: per-channel power selects the one carrying the voice.
        let listening = mic.listen(rate, channels, self.request.clone(), move |frames| {
            let n = frames.len();
            let power: Vec<f32> = (0..frames.channels())
                .map(|c| (0..n).map(|i| frames.sample(c, i).powi(2)).sum::<f32>() / n as f32)
                .collect();
            let c = pick_channel(&power, chosen.load(Ordering::Relaxed));
            if chosen.swap(c, Ordering::Relaxed) != c {
                vlog!("canal con voz: {c} ({:.0} dB)", 10.0 * power[c].max(1e-10).log10());
            }
            meter(&level, loudness(power[c]));
            c
        });
        if let Err(why) = listening {
            elog!("voice: {why}");
            return Err(Problem::NoMic);
        }
        self.engine = Some(mic);
        // Open the first task before starting the microphone.
        self.open_task()?;
        let started = self.engine.as_ref().ok_or(Problem::NoMic)?.start();
        started.map_err(Problem::Failed)
    }

    /// Opens a new request for the microphone and its recognition task.
    fn open_task(&mut self) -> Result<(), Problem> {
        let recognizer = self.recognizer.as_ref().ok_or(Problem::Unavailable)?;
        self.task_id += 1;
        self.task_start = Instant::now();
        let (proxy, gen, task) = (self.proxy.clone(), self.gen, self.task_id);
        let request = ffi::speech::Request::new(self.on_device, &self.context).ok_or(Problem::Unavailable)?;
        // Callbacks arrive on the main queue and only post events.
        let t = recognizer.recognize(&request, move |r| {
            let ev = match r {
                Recognized::Heard { text, last, closes } => Event::Heard { task, text, last, closes },
                Recognized::Failed { code, domain, message } => Event::Failed { task, code, domain, message },
            };
            let _ = proxy.send_event(UserEvent::Voice(gen, ev));
        });
        self.request.set(request);
        self.task = Some(t.ok_or(Problem::Unavailable)?);
        Ok(())
    }

    /// The task ended (with a final result or an error). If still listening, open another;
    /// otherwise end the session. Returns `Some` when the session ends.
    fn task_over(&mut self, error: Option<String>) -> Option<Option<Problem>> {
        self.transcript.next_task();
        self.task = None;
        if self.phase != Phase::Listening {
            self.teardown();
            return Some(None);
        }
        // A task that fails right after opening, twice in a row, will not fix itself.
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

    /// Deadlines (silence, finish wait): sends a `Tick` event every `TICK` while active.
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
            engine.stop();
        }
        self.level.store(0, Ordering::Relaxed);
    }

    /// Tears down everything: microphone, task, and timer. Later events are ignored (different `gen`).
    fn teardown(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        self.stop_audio();
        self.request.close();
        if let Some(t) = self.task.take() {
            t.cancel();
        }
        self.recognizer = None;
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// How loud an audio chunk is from its mean power (mean of squares), from 0 (silence) to 1
/// (loud speech): −55 dB to −15 dB.
fn loudness(power: f32) -> f32 {
    let db = 10.0 * power.max(1e-10).log10();
    ((db + 55.0) / 40.0).clamp(0.0, 1.0)
}

/// Moves the level toward `target` like a VU meter: fast attack, slow decay.
fn meter(level: &AtomicU32, target: f32) {
    let old = f32::from_bits(level.load(Ordering::Relaxed));
    let new = if target > old { old + (target - old) * 0.6 } else { old + (target - old) * 0.12 };
    level.store(new.to_bits(), Ordering::Relaxed);
}

/// Channel carrying the voice: the loudest one, without switching back and forth on small
/// differences (keep the current channel unless another is at least 6 dB louder).
fn pick_channel(power: &[f32], current: usize) -> usize {
    let best = (0..power.len()).max_by(|&a, &b| power[a].total_cmp(&power[b])).unwrap_or(0);
    match power.get(current) {
        Some(&p) if power[best] <= p * 4.0 => current,
        _ => best,
    }
}

/// Dictation locale: the first preferred language supported, exact or another variant
/// (`es-419` → `es-MX`), falling back to English.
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

/// Test sources for the bench (scripts/bench), instead of the microphone:
/// - `MIDTERM_VOICE_FAKE=N`: no permissions or recognizer; plays the first N scripted phrases and
///   a fluctuating level (all phrases if N is omitted). For testing the button and text display.
/// - `MIDTERM_VOICE_FILE=path`: real recognizer fed from an audio file at real-time pace (as if
///   spoken). Needs speech recognition permission, not microphone permission.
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

    /// Feeds audio from `path` (any format readable by `AVAudioFile`) to the active request,
    /// in 1024-sample chunks at real-time pace, followed by silence.
    pub(super) fn from_file(v: &mut Voice, path: std::path::PathBuf) -> Result<(), Problem> {
        v.open_task()?;
        let level = v.level.clone();
        ffi::speech::feed_file(&path, v.request.clone(), v.alive.clone(), move |samples| {
            let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
            meter(&level, loudness(power));
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::context_words;

    /// Every permission that can be requested on behalf of Midterm (dictation, pages in the
    /// built-in browser, programs inside terminals) has a usage description in English and Spanish:
    /// without it, macOS terminates the app immediately on request.
    #[test]
    fn bundle_explains_permissions() {
        let plist = include_str!("../../assets/Info.plist");
        let es = include_str!("../../assets/es.lproj/InfoPlist.strings");
        let keys: Vec<&str> = plist
            .split("<key>")
            .filter_map(|k| k.split_once("</key>").map(|(k, _)| k))
            .filter(|k| k.ends_with("UsageDescription"))
            .collect();
        for k in ["NSMicrophoneUsageDescription", "NSSpeechRecognitionUsageDescription", "NSCameraUsageDescription"] {
            assert!(keys.contains(&k), "falta {k} en Info.plist");
        }
        for k in keys {
            assert!(es.contains(&format!("\"{k}\" = \"")), "falta {k} en es.lproj");
        }
    }

    #[test]
    fn strips_repeated_sentences() {
        assert_eq!(strip_words("Hola, qué tal. Bien", "Hola, qué tal."), Some("Bien"));
        // Ignoring case and punctuation.
        assert_eq!(strip_words("hola que tal y tú", "Hola, ¿qué tal?"), None);
        assert_eq!(strip_words("Hola qué tal y tú", "Hola, qué tal"), Some("y tú"));
        assert_eq!(strip_words("Otra cosa", "Hola"), None);
        assert_eq!(strip_words("Hola", ""), None);
        assert_eq!(strip_words("Hola", "Hola."), Some(""));
    }

    #[test]
    fn sentences_reset_after_a_pause() {
        // macOS 27 resets after a pause and repeats the last phrase on stop.
        let mut t = Transcript::default();
        assert!(t.heard("Arregla", false));
        assert!(t.heard("Arregla el login.", true));
        assert!(t.heard("Y añade", false));
        assert!(t.heard("Y añade tests.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        assert!(!t.heard("Y añade tests.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        // Repeated and corrected: replaces the previous one.
        assert!(t.heard("Y añade tests e2e.", true));
        assert_eq!(t.text(), "Arregla el login. Y añade tests e2e.");
    }

    #[test]
    fn a_pause_mid_sentence_continues_it() {
        // Actual recognizer output (no periods): the sentence continues in lowercase.
        let mut t = Transcript::with_names(&context_words(Some("midterm")));
        t.heard("Arregla el bug del login", false);
        t.heard("Arregla el bug del login", true);
        t.heard("Y añade test para el formulario", false);
        assert_eq!(t.text(), "Arregla el bug del login y añade test para el formulario");
        t.heard("Y añade test para el formulario de registro", true);
        t.heard("Y añade test para el formulario de registro", true);
        assert_eq!(t.text(), "Arregla el bug del login y añade test para el formulario de registro");
        // Proper names and acronyms stay as-is.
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
        // macOS versions that prepend already-finalized phrases.
        let mut t = Transcript::default();
        t.heard("Arregla el login.", true);
        t.heard("Arregla el login. Y añade", false);
        assert_eq!(t.text(), "Arregla el login. Y añade");
        t.heard("Arregla el login. Y añade tests.", true);
        assert_eq!(t.text(), "Arregla el login. Y añade tests.");
        t.heard("Arregla el login. Y añade tests. Gracias", false);
        assert_eq!(t.text(), "Arregla el login. Y añade tests. Gracias");
        // Final result with everything: only the missing part counts.
        t.heard("Arregla el login. Y añade tests. Gracias.", true);
        assert_eq!(t.text(), "Arregla el login. Y añade tests. Gracias.");
        assert!(!t.heard("Arregla el login. Y añade tests. Gracias.", true));
    }

    #[test]
    fn a_new_task_keeps_what_was_heard() {
        let mut t = Transcript::default();
        t.heard("Primera parte", false);
        t.next_task();
        // The new task starts fresh: previous text is kept.
        t.heard("segunda", false);
        assert_eq!(t.text(), "Primera parte segunda");
        // Revisions of the in-progress phrase replace rather than append.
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
        // Microphone on the third channel of an interface; the rest are silent.
        assert_eq!(pick_channel(&[0.0, 0.0, 0.01, 0.0], 0), 2);
        // Two nearly equal channels (stereo mix): do not bounce between them.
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
        // Another variant of the same language takes precedence over a different language.
        assert_eq!(pick(&["es-419", "en-US"]), "es-ES");
        assert_eq!(pick(&["xx-YY", "fr"]), "fr-FR");
        assert_eq!(pick(&[]), "en-US");
    }
}
