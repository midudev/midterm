//! Dictado: el reconocimiento de voz de macOS (`Speech`) y el micrófono (`AVAudioEngine`).
//!
//! Los mensajes van por el runtime (las clases se buscan por nombre): `objc2-speech` y
//! `objc2-avf-audio` marcan como `unsafe` todos sus métodos, así que no ganaríamos nada.

use std::ffi::CStr;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSArray, NSError, NSString};

#[link(name = "Speech", kind = "framework")]
extern "C" {}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

/// `SFSpeechRecognitionTaskHintDictation`.
const HINT_DICTATION: isize = 1;
/// `AVMediaTypeAudio`.
const MEDIA_AUDIO: &str = "soun";

fn class(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

fn nsstring(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Permiso del reconocimiento de voz (`SFSpeechRecognizerAuthorizationStatus`: 0 sin decidir,
/// 3 concedido; el resto, denegado). `None` si no hay reconocimiento de voz.
pub fn speech_permission() -> Option<isize> {
    let cls = class(c"SFSpeechRecognizer")?;
    // SAFETY: método de clase de `SFSpeechRecognizer` sin argumentos.
    Some(unsafe { msg_send![cls, authorizationStatus] })
}

/// Pide el permiso del reconocimiento de voz; `done` se llama (en otro hilo) cuando se contesta.
pub fn ask_speech_permission(done: impl Fn() + Send + Sync + 'static) {
    let Some(cls) = class(c"SFSpeechRecognizer") else { return };
    let block = RcBlock::new(move |_status: isize| done());
    // SAFETY: `requestAuthorization:` recibe un bloque `void (^)(SFSpeechRecognizerAuthorizationStatus)`;
    // lo que hace se puede llamar desde cualquier hilo (`Send + Sync`).
    unsafe {
        let _: () = msg_send![cls, requestAuthorization: &*block];
    }
}

/// Permiso del micrófono (`AVAuthorizationStatus`, con los mismos valores). `None` si no hay.
pub fn mic_permission() -> Option<isize> {
    let cls = class(c"AVCaptureDevice")?;
    // SAFETY: método de clase de `AVCaptureDevice` con un tipo de medio.
    Some(unsafe { msg_send![cls, authorizationStatusForMediaType: &*nsstring(MEDIA_AUDIO)] })
}

/// Pide el permiso del micrófono; `done` se llama (en otro hilo) cuando se contesta.
pub fn ask_mic_permission(done: impl Fn() + Send + Sync + 'static) {
    let Some(cls) = class(c"AVCaptureDevice") else { return };
    let block = RcBlock::new(move |_granted: Bool| done());
    // SAFETY: `requestAccessForMediaType:completionHandler:` recibe un tipo de medio y un bloque
    // `void (^)(BOOL)`, que se puede llamar desde cualquier hilo.
    unsafe {
        let _: () = msg_send![cls, requestAccessForMediaType: &*nsstring(MEDIA_AUDIO), completionHandler: &*block];
    }
}

/// Los idiomas preferidos del sistema (Ajustes › General › Idioma), en orden.
pub fn preferred_languages() -> Vec<String> {
    let Some(cls) = class(c"NSLocale") else { return Vec::new() };
    // SAFETY: `+[NSLocale preferredLanguages]` devuelve un NSArray de NSString.
    let list: Option<Retained<NSArray<NSString>>> = unsafe { msg_send![cls, preferredLanguages] };
    list.map(|l| l.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
}

/// Los idiomas que sabe reconocer (identificadores de `NSLocale`).
pub fn supported_locales() -> Vec<String> {
    let Some(cls) = class(c"SFSpeechRecognizer") else { return Vec::new() };
    // SAFETY: `supportedLocales` devuelve un NSSet de NSLocale, y `allObjects` un NSArray con ellos.
    unsafe {
        let set: Option<Retained<AnyObject>> = msg_send![cls, supportedLocales];
        let all: Option<Retained<NSArray<AnyObject>>> = set.and_then(|s| msg_send![&*s, allObjects]);
        let Some(all) = all else { return Vec::new() };
        all.iter()
            .filter_map(|loc| {
                let id: Option<Retained<NSString>> = msg_send![&*loc, localeIdentifier];
                id.map(|s| s.to_string())
            })
            .collect()
    }
}

/// Un `SFSpeechRecognizer`.
pub struct Recognizer(Retained<AnyObject>);

/// Lo que llega del reconocedor.
pub enum Recognized {
    /// Lo oído hasta ahora, entero. `last`: la tarea ha terminado; `closes`: cierra una frase.
    Heard {
        text: String,
        last: bool,
        closes: bool,
    },
    Failed {
        code: isize,
        domain: String,
        message: String,
    },
}

impl Recognizer {
    /// El reconocedor del idioma `locale` o, si no lo hay, el de por defecto.
    pub fn new(locale: &str) -> Option<Recognizer> {
        let cls = class(c"SFSpeechRecognizer")?;
        let locale_cls = class(c"NSLocale")?;
        // SAFETY: `localeWithLocaleIdentifier:` e `initWithLocale:` con sus tipos;
        // `initWithLocale:` devuelve nil si el idioma no se reconoce.
        unsafe {
            let locale: Option<Retained<AnyObject>> =
                msg_send![locale_cls, localeWithLocaleIdentifier: &*nsstring(locale)];
            let a: Allocated<AnyObject> = msg_send![cls, alloc];
            let r: Option<Retained<AnyObject>> = msg_send![a, initWithLocale: &*locale?];
            r.or_else(|| msg_send![cls, new]).map(Recognizer)
        }
    }

    pub fn available(&self) -> bool {
        // SAFETY: propiedad de `SFSpeechRecognizer`.
        unsafe { msg_send![&*self.0, isAvailable] }
    }

    /// Puede reconocer en el propio equipo, sin red.
    pub fn on_device(&self) -> bool {
        // SAFETY: propiedad de `SFSpeechRecognizer`.
        unsafe { msg_send![&*self.0, supportsOnDeviceRecognition] }
    }

    /// Que las respuestas lleguen en el hilo principal (el del bucle de eventos).
    pub fn answer_on_main(&self) {
        let Some(q) = class(c"NSOperationQueue") else { return };
        // SAFETY: `mainQueue` es un NSOperationQueue, lo que pide `setQueue:`.
        unsafe {
            let main: Option<Retained<AnyObject>> = msg_send![q, mainQueue];
            if let Some(main) = main {
                let _: () = msg_send![&*self.0, setQueue: &*main];
            }
        }
    }

    /// Empieza a reconocer lo que llegue a `request`; `f` recibe cada resultado.
    pub fn recognize(&self, request: &Request, f: impl Fn(Recognized) + Send + Sync + 'static) -> Option<Task> {
        let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            // SAFETY: el reconocedor da un `SFSpeechRecognitionResult` (o nil) y un NSError (o nil),
            // vivos mientras dura la llamada.
            unsafe {
                if let Some(r) = result.as_ref() {
                    let best: Option<Retained<AnyObject>> = msg_send![r, bestTranscription];
                    let text: Option<Retained<NSString>> = best.and_then(|b| msg_send![&*b, formattedString]);
                    let last: bool = msg_send![r, isFinal];
                    let meta: Option<Retained<AnyObject>> = msg_send![r, speechRecognitionMetadata];
                    let text = text.map(|t| t.to_string()).unwrap_or_default();
                    f(Recognized::Heard { text, last, closes: meta.is_some() });
                }
                if let Some(e) = error.as_ref() {
                    let (code, domain, message) =
                        (e.code(), e.domain().to_string(), e.localizedDescription().to_string());
                    f(Recognized::Failed { code, domain, message });
                }
            }
        });
        // SAFETY: `recognitionTaskWithRequest:resultHandler:` con una petición y un bloque
        // `void (^)(SFSpeechRecognitionResult *, NSError *)`.
        let task: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*self.0, recognitionTaskWithRequest: &*request.0, resultHandler: &*handler] };
        task.map(Task)
    }
}

/// Una `SFSpeechAudioBufferRecognitionRequest`: el audio que se le va dando.
pub struct Request(Retained<AnyObject>);

impl Request {
    /// Para dictar, con resultados parciales y puntuación. `on_device`: sin red. `context`:
    /// palabras que debe esperar.
    pub fn new(on_device: bool, context: &[String]) -> Option<Request> {
        let cls = class(c"SFSpeechAudioBufferRecognitionRequest")?;
        // SAFETY: propiedades de `SFSpeechRecognitionRequest` con sus tipos.
        unsafe {
            let request: Option<Retained<AnyObject>> = msg_send![cls, new];
            let request = request?;
            let _: () = msg_send![&*request, setShouldReportPartialResults: true];
            let _: () = msg_send![&*request, setTaskHint: HINT_DICTATION];
            let _: () = msg_send![&*request, setAddsPunctuation: true];
            if on_device {
                let _: () = msg_send![&*request, setRequiresOnDeviceRecognition: true];
            }
            if !context.is_empty() {
                let words: Vec<Retained<NSString>> = context.iter().map(|w| nsstring(w)).collect();
                let _: () = msg_send![&*request, setContextualStrings: &*NSArray::from_retained_slice(&words)];
            }
            Some(Request(request))
        }
    }

    /// Ya no llega más audio.
    pub fn end_audio(&self) {
        // SAFETY: método de `SFSpeechAudioBufferRecognitionRequest`.
        unsafe {
            let _: () = msg_send![&*self.0, endAudio];
        }
    }

    fn append(&self, buffer: &AnyObject) {
        // SAFETY: `buffer` es un `AVAudioPCMBuffer`; la petición está hecha para recibirlo desde el
        // hilo del micrófono.
        unsafe {
            let _: () = msg_send![&*self.0, appendAudioPCMBuffer: buffer];
        }
    }
}

/// Una `SFSpeechRecognitionTask`.
pub struct Task(Retained<AnyObject>);

impl Task {
    pub fn cancel(&self) {
        // SAFETY: método de `SFSpeechRecognitionTask`.
        unsafe {
            let _: () = msg_send![&*self.0, cancel];
        }
    }
}

/// La petición en curso, compartida con el hilo del audio, que le da el micrófono. Cambia cuando
/// se abre otra tarea.
pub struct Feed(Mutex<Option<Request>>);

// SAFETY: `SFSpeechAudioBufferRecognitionRequest` está hecha para recibir audio desde el hilo de
// la escucha del micrófono (`appendAudioPCMBuffer:`) mientras el principal la crea y la cierra; el
// cerrojo ordena el cambio de una petición a otra, y la petición no sale de él.
unsafe impl Send for Feed {}
// SAFETY: como `Send`: todo acceso pasa por el cerrojo.
unsafe impl Sync for Feed {}

impl Default for Feed {
    fn default() -> Feed {
        Feed(Mutex::new(None))
    }
}

impl Feed {
    /// El audio pasa a ir a `request`.
    pub fn set(&self, request: Request) {
        if let Ok(mut r) = self.0.lock() {
            *r = Some(request);
        }
    }

    /// Ya no llega más audio a la petición en curso (que sigue siéndolo).
    pub fn end_audio(&self) {
        if let Ok(r) = self.0.lock() {
            if let Some(r) = r.as_ref() {
                r.end_audio();
            }
        }
    }

    /// Cierra la petición en curso: ya no hay ninguna.
    pub fn close(&self) {
        if let Ok(mut r) = self.0.lock() {
            if let Some(r) = r.take() {
                r.end_audio();
            }
        }
    }

    fn append(&self, buffer: &AnyObject) {
        if let Ok(r) = self.0.lock() {
            if let Some(r) = r.as_ref() {
                r.append(buffer);
            }
        }
    }
}

/// Las muestras de un búfer del micrófono (`f32`), por canal.
pub struct Frames<'a> {
    data: *const *mut f32,
    stride: usize,
    len: usize,
    channels: usize,
    _buffer: PhantomData<&'a AnyObject>,
}

impl Frames<'_> {
    /// Las del búfer `buffer` (un `AVAudioPCMBuffer` en `f32`), si las hay.
    ///
    /// # Safety
    /// `buffer` es un `AVAudioPCMBuffer` en `f32`.
    unsafe fn of(buffer: &AnyObject, fallback_channels: usize) -> Option<Frames<'_>> {
        // SAFETY: propiedades de `AVAudioPCMBuffer` y `AVAudioFormat`.
        let (len, data, stride, format): (u32, *const *mut f32, usize, *mut AnyObject) = unsafe {
            (
                msg_send![buffer, frameLength],
                msg_send![buffer, floatChannelData],
                msg_send![buffer, stride],
                msg_send![buffer, format],
            )
        };
        let (channels, interleaved) = match unsafe { format.as_ref() } {
            Some(fmt) => {
                let ch: u32 = unsafe { msg_send![fmt, channelCount] };
                let inter: bool = unsafe { msg_send![fmt, isInterleaved] };
                (ch as usize, inter)
            },
            None => (fallback_channels, stride > 1),
        };
        if len == 0 || channels == 0 || data.is_null() {
            return None;
        }
        if interleaved || stride > 1 {
            if stride < channels || unsafe { (*data).is_null() } {
                return None;
            }
        } else {
            for c in 0..channels {
                if unsafe { (*data.add(c)).is_null() } {
                    return None;
                }
            }
        }
        Some(Frames { data, stride, len: len as usize, channels, _buffer: PhantomData })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// La muestra `i` del canal `c`.
    pub fn sample(&self, c: usize, i: usize) -> f32 {
        assert!(c < self.channels && i < self.len, "muestra fuera del búfer");
        // SAFETY: dentro del búfer: entrelazado (`stride` > 1), todo va en el primer canal; si
        // no, cada canal tiene el suyo de `len` muestras.
        unsafe {
            if self.stride > 1 {
                *(*self.data).add(i * self.stride + c)
            } else {
                *(*self.data.add(c)).add(i)
            }
        }
    }
}

/// El micrófono: un `AVAudioEngine` con su entrada.
pub struct Mic(Retained<AnyObject>);

impl Mic {
    /// La entrada de audio del sistema, con sus canales y su frecuencia. `None` sin micrófono:
    /// el formato viene vacío, y poner la escucha con él lanzaría una excepción de Objective-C.
    pub fn open() -> Option<(Mic, u32, f64)> {
        let cls = class(c"AVAudioEngine")?;
        // SAFETY: métodos de `AVAudioEngine`, `AVAudioInputNode` y `AVAudioFormat` con sus tipos.
        unsafe {
            let engine: Option<Retained<AnyObject>> = msg_send![cls, new];
            let engine = engine?;
            let input: Option<Retained<AnyObject>> = msg_send![&*engine, inputNode];
            let input = input?;
            let (mut channels, mut rate) = (0u32, 0f64);
            for f in [msg_send![&*input, inputFormatForBus: 0usize], msg_send![&*input, outputFormatForBus: 0usize]] {
                let f: Option<Retained<AnyObject>> = f;
                let f = f?;
                rate = msg_send![&*f, sampleRate];
                channels = msg_send![&*f, channelCount];
                if rate <= 0.0 || channels == 0 {
                    return None;
                }
            }
            Some((Mic(engine), channels, rate))
        }
    }

    /// Pone la escucha. `pick` recibe cada búfer en el hilo del audio y dice
    /// qué canal lleva la voz: con varios, solo ese pasa (en mono) a la petición de `feed`; con
    /// uno, el búfer tal cual. Falla si el micrófono se ha desconectado desde `open`.
    pub fn listen(
        &self,
        rate: f64,
        channels: u32,
        feed: Arc<Feed>,
        pick: impl Fn(&Frames) -> usize + Send + Sync + 'static,
    ) -> Result<(), String> {
        let mono = if channels > 1 { mono_format(rate) } else { None };
        let pcm = class(c"AVAudioPCMBuffer").ok_or("AVAudioPCMBuffer")?;
        let chans = channels as usize;
        let tap = RcBlock::new(move |buffer: *mut AnyObject, _when: *mut AnyObject| {
            // SAFETY: AVAudioEngine da un `AVAudioPCMBuffer` del formato de la entrada (`chans`
            // canales en `f32`) vivo mientras dura la llamada.
            let Some(buffer) = (unsafe { buffer.as_ref() }) else { return };
            // SAFETY: como arriba.
            let Some(frames) = (unsafe { Frames::of(buffer, chans) }) else { return };
            let c = pick(&frames);
            // SAFETY: un `AVAudioPCMBuffer` nuevo de `mono` (un canal `f32`) con sitio para
            // `len` muestras, en el que se escriben esas.
            let feed_buf: Option<Retained<AnyObject>> = mono.as_ref().filter(|_| c < chans).and_then(|fmt| unsafe {
                let n = frames.len();
                let a: Allocated<AnyObject> = msg_send![pcm, alloc];
                let out: Option<Retained<AnyObject>> = msg_send![a, initWithPCMFormat: &**fmt, frameCapacity: n as u32];
                let out = out?;
                let dst: *const *mut f32 = msg_send![&*out, floatChannelData];
                if dst.is_null() || (*dst).is_null() {
                    return None;
                }
                let dst = std::slice::from_raw_parts_mut(*dst, n);
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = frames.sample(c, i);
                }
                let _: () = msg_send![&*out, setFrameLength: n as u32];
                Some(out)
            });
            feed.append(feed_buf.as_deref().unwrap_or(buffer));
        });
        // SAFETY: la entrada de un `AVAudioEngine`, que es un `AVAudioNode`; lo que toca el bloque se
        // puede usar desde el hilo del audio (`Send + Sync`, la petición bajo su cerrojo, el formato
        // solo se lee).
        unsafe {
            let input: Option<Retained<AnyObject>> = msg_send![&*self.0, inputNode];
            install_tap(&*input.ok_or("inputNode")?, &tap)
        }
    }

    /// Enciende el micrófono. Antes prepara el motor: no se hace aparte porque `prepare` no tiene
    /// cómo contar un fallo.
    pub fn start(&self) -> Result<(), String> {
        // SAFETY: método de `AVAudioEngine`.
        let started: Result<(), Retained<NSError>> = unsafe { msg_send![&*self.0, startAndReturnError: _] };
        started.map_err(|e| e.localizedDescription().to_string())
    }

    /// Quita la escucha y apaga el micrófono.
    pub fn stop(&self) {
        // SAFETY: métodos de `AVAudioEngine` y `AVAudioInputNode`.
        unsafe {
            let input: Option<Retained<AnyObject>> = msg_send![&*self.0, inputNode];
            if let Some(input) = input {
                let _: () = msg_send![&*input, removeTapOnBus: 0usize];
            }
            let _: () = msg_send![&*self.0, stop];
        }
    }
}

/// Lo que recibe una escucha: el `AVAudioPCMBuffer` y su `AVAudioTime`.
type Tap = dyn Fn(*mut AnyObject, *mut AnyObject);

/// Pone `tap` a la salida de `node`. Con la variante que da el error (macOS 27): la otra lanza una
/// excepción de Objective-C si el micrófono ya no está, y con `panic = "abort"` ni siquiera
/// `objc2::exception::catch` puede recogerla: cerraría la app.
///
/// # Safety
/// `node` es un `AVAudioNode` y `tap` se puede llamar desde cualquier hilo.
unsafe fn install_tap(node: &AnyObject, tap: &RcBlock<Tap>) -> Result<(), String> {
    let none: Option<&AnyObject> = None;
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: lo garantiza quien llama. `error` apunta a un `NSError` del autorelease pool o a nada.
    unsafe {
        let ok: bool = msg_send![
            node, installTapOnBus: 0usize, bufferSize: 1024u32, format: none, error: &mut error, block: &**tap
        ];
        match error.as_ref() {
            _ if ok => Ok(()),
            Some(e) => Err(e.localizedDescription().to_string()),
            None => Err("installTapOnBus".into()),
        }
    }
}

/// Formato de un canal `f32` a `rate` Hz.
fn mono_format(rate: f64) -> Option<Retained<AnyObject>> {
    // SAFETY: inicializador de `AVAudioFormat` con sus tipos.
    unsafe {
        let a: Allocated<AnyObject> = msg_send![class(c"AVAudioFormat")?, alloc];
        msg_send![a, initStandardFormatWithSampleRate: rate, channels: 1u32]
    }
}

/// Pruebas: pasa a la petición de `feed` el audio del fichero `path`, a su ritmo, y después
/// silencio, mientras `alive`. `samples` recibe las muestras del primer canal de cada trozo.
pub fn feed_file(path: &Path, feed: Arc<Feed>, alive: Arc<AtomicBool>, samples: impl Fn(&[f32]) + Send + 'static) {
    let Some(path) = path.to_str().map(str::to_string) else { return };
    std::thread::spawn(move || {
        let (Some(url_cls), Some(file_cls), Some(pcm)) =
            (class(c"NSURL"), class(c"AVAudioFile"), class(c"AVAudioPCMBuffer"))
        else {
            return;
        };
        // SAFETY: métodos de `NSURL`, `AVAudioFile`, `AVAudioFormat` y `AVAudioPCMBuffer` con sus
        // tipos; los búferes son de un canal `f32` (el formato de proceso) con 1024 muestras.
        unsafe {
            let url: Option<Retained<AnyObject>> = msg_send![url_cls, fileURLWithPath: &*nsstring(&path)];
            let Some(url) = url else { return };
            let a: Allocated<AnyObject> = msg_send![file_cls, alloc];
            let file: Result<Retained<AnyObject>, Retained<NSError>> = msg_send![a, initForReading: &*url, error: _];
            let file = match file {
                Ok(f) => f,
                Err(e) => {
                    let _ = std::io::Write::write_fmt(
                        &mut std::io::stderr(),
                        format_args!("voice: no se puede leer {path}: {}\n", e.localizedDescription()),
                    );
                    return;
                },
            };
            let format: Retained<AnyObject> = msg_send![&*file, processingFormat];
            let rate: f64 = msg_send![&*format, sampleRate];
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
                let data: *const *mut f32 = msg_send![&*buf, floatChannelData];
                if data.is_null() || (*data).is_null() {
                    return;
                }
                if eof {
                    let _: () = msg_send![&*buf, setFrameLength: 1024u32];
                    std::ptr::write_bytes(*data, 0, 1024);
                }
                let n: u32 = msg_send![&*buf, frameLength];
                samples(std::slice::from_raw_parts(*data, n as usize));
                feed.append(&buf);
                std::thread::sleep(Duration::from_secs_f64(f64::from(n) / rate.max(1.0)));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sin tocar el micrófono: la escucha se pone en un nodo mezclador.
    #[test]
    fn a_tap_that_cannot_be_installed_is_an_error_not_an_exception() {
        let new = |name| -> Retained<AnyObject> {
            // SAFETY: inicializadores sin argumentos.
            unsafe { msg_send![class(name).unwrap(), new] }
        };
        let (engine, node) = (new(c"AVAudioEngine"), new(c"AVAudioMixerNode"));
        let tap: RcBlock<Tap> = RcBlock::new(|_: *mut AnyObject, _: *mut AnyObject| {});
        // SAFETY: un nodo, con un bloque que no hace nada.
        let install = || unsafe { install_tap(&node, &tap) };
        // Todavía no es de ningún motor.
        assert!(install().is_err());
        // SAFETY: método de `AVAudioEngine`.
        unsafe {
            let _: () = msg_send![&*engine, attachNode: &*node];
        }
        install().unwrap();
        // Solo cabe una.
        assert!(install().is_err());
    }
}
