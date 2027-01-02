//! Dictation: macOS speech recognition (`Speech`) and microphone capture (`AVAudioEngine`).
//!
//! Messages go through the ObjC runtime (classes looked up by name): `objc2-speech` and
//! `objc2-avf-audio` mark all their methods `unsafe`, so using them would add no safety.

use std::ffi::{c_void, CStr};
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

/// Speech recognition authorization (`SFSpeechRecognizerAuthorizationStatus`: 0 not determined,
/// 3 authorized, others denied). Returns `None` if speech recognition is unavailable.
pub fn speech_permission() -> Option<isize> {
    let cls = class(c"SFSpeechRecognizer")?;
    // SAFETY: zero-argument class method on `SFSpeechRecognizer`.
    Some(unsafe { msg_send![cls, authorizationStatus] })
}

/// Requests speech recognition permission; invokes `done` (on another thread) upon response.
pub fn ask_speech_permission(done: impl Fn() + Send + Sync + 'static) {
    let Some(cls) = class(c"SFSpeechRecognizer") else { return };
    let block = RcBlock::new(move |_status: isize| done());
    // SAFETY: `requestAuthorization:` takes a `void (^)(SFSpeechRecognizerAuthorizationStatus)` block;
    // the closure is safe to call from any thread (`Send + Sync`).
    unsafe {
        let _: () = msg_send![cls, requestAuthorization: &*block];
    }
}

/// Microphone authorization (`AVAuthorizationStatus`, using the same status values), or `None` if unavailable.
pub fn mic_permission() -> Option<isize> {
    let cls = class(c"AVCaptureDevice")?;
    // SAFETY: class method on `AVCaptureDevice` taking a media type string.
    Some(unsafe { msg_send![cls, authorizationStatusForMediaType: &*nsstring(MEDIA_AUDIO)] })
}

/// Requests microphone permission; invokes `done` (on another thread) upon response.
pub fn ask_mic_permission(done: impl Fn() + Send + Sync + 'static) {
    let Some(cls) = class(c"AVCaptureDevice") else { return };
    let block = RcBlock::new(move |_granted: Bool| done());
    // SAFETY: `requestAccessForMediaType:completionHandler:` takes a media type and a
    // `void (^)(BOOL)` block that is safe to call from any thread.
    unsafe {
        let _: () = msg_send![cls, requestAccessForMediaType: &*nsstring(MEDIA_AUDIO), completionHandler: &*block];
    }
}

/// System preferred languages (Settings > General > Language), in order.
pub fn preferred_languages() -> Vec<String> {
    let Some(cls) = class(c"NSLocale") else { return Vec::new() };
    // SAFETY: `+[NSLocale preferredLanguages]` returns an `NSArray<NSString>`.
    let list: Option<Retained<NSArray<NSString>>> = unsafe { msg_send![cls, preferredLanguages] };
    list.map(|l| l.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
}

/// Locales supported by speech recognition (`NSLocale` identifiers).
pub fn supported_locales() -> Vec<String> {
    let Some(cls) = class(c"SFSpeechRecognizer") else { return Vec::new() };
    // SAFETY: `supportedLocales` returns an `NSSet<NSLocale>`, and `allObjects` returns an `NSArray` of them.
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

/// Wrapper around `SFSpeechRecognizer`.
pub struct Recognizer(Retained<AnyObject>);

/// Events emitted by the recognizer.
pub enum Recognized {
    /// Full transcription heard so far. `last`: task finished; `closes`: finalizes a phrase.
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
    /// Creates a recognizer for `locale`, falling back to the system default if unavailable.
    pub fn new(locale: &str) -> Option<Recognizer> {
        let cls = class(c"SFSpeechRecognizer")?;
        let locale_cls = class(c"NSLocale")?;
        // SAFETY: `localeWithLocaleIdentifier:` and `initWithLocale:` called with matching types;
        // `initWithLocale:` returns nil if the locale is unsupported.
        unsafe {
            let locale: Option<Retained<AnyObject>> =
                msg_send![locale_cls, localeWithLocaleIdentifier: &*nsstring(locale)];
            let a: Allocated<AnyObject> = msg_send![cls, alloc];
            let r: Option<Retained<AnyObject>> = msg_send![a, initWithLocale: &*locale?];
            r.or_else(|| msg_send![cls, new]).map(Recognizer)
        }
    }

    pub fn available(&self) -> bool {
        // SAFETY: property on `SFSpeechRecognizer`.
        unsafe { msg_send![&*self.0, isAvailable] }
    }

    /// Whether on-device (offline) recognition is supported.
    pub fn on_device(&self) -> bool {
        // SAFETY: property on `SFSpeechRecognizer`.
        unsafe { msg_send![&*self.0, supportsOnDeviceRecognition] }
    }

    /// Delivers recognition callbacks on the main thread (event loop).
    pub fn answer_on_main(&self) {
        let Some(q) = class(c"NSOperationQueue") else { return };
        // SAFETY: `mainQueue` is an `NSOperationQueue`, as expected by `setQueue:`.
        unsafe {
            let main: Option<Retained<AnyObject>> = msg_send![q, mainQueue];
            if let Some(main) = main {
                let _: () = msg_send![&*self.0, setQueue: &*main];
            }
        }
    }

    /// Starts recognizing audio fed into `request`, invoking `f` for each result.
    pub fn recognize(&self, request: &Request, f: impl Fn(Recognized) + Send + Sync + 'static) -> Option<Task> {
        let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            // SAFETY: the recognizer passes an `SFSpeechRecognitionResult` (or nil) and an `NSError`
            // (or nil), both valid for the duration of the callback.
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
        // SAFETY: `recognitionTaskWithRequest:resultHandler:` called with a request and a
        // `void (^)(SFSpeechRecognitionResult *, NSError *)` block.
        let task: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*self.0, recognitionTaskWithRequest: &*request.0, resultHandler: &*handler] };
        task.map(Task)
    }
}

/// Wrapper around `SFSpeechAudioBufferRecognitionRequest` that receives audio buffers.
pub struct Request(Retained<AnyObject>);

impl Request {
    /// Creates a dictation request with partial results and punctuation. `on_device`: offline
    /// only. `context`: hint words to bias recognition.
    pub fn new(on_device: bool, context: &[String]) -> Option<Request> {
        let cls = class(c"SFSpeechAudioBufferRecognitionRequest")?;
        // SAFETY: properties on `SFSpeechRecognitionRequest` called with matching types.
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

    /// Signals that no more audio will be appended.
    pub fn end_audio(&self) {
        // SAFETY: method on `SFSpeechAudioBufferRecognitionRequest`.
        unsafe {
            let _: () = msg_send![&*self.0, endAudio];
        }
    }

    fn append(&self, buffer: &AnyObject) {
        // SAFETY: `buffer` is an `AVAudioPCMBuffer`; the request is designed to accept buffers
        // from the audio capture thread.
        unsafe {
            let _: () = msg_send![&*self.0, appendAudioPCMBuffer: buffer];
        }
    }
}

/// Wrapper around `SFSpeechRecognitionTask`.
pub struct Task(Retained<AnyObject>);

impl Task {
    pub fn cancel(&self) {
        // SAFETY: method on `SFSpeechRecognitionTask`.
        unsafe {
            let _: () = msg_send![&*self.0, cancel];
        }
    }
}

/// Active recognition request shared with the audio thread feeding microphone buffers. Replaced
/// whenever a new recognition task starts.
pub struct Feed(Mutex<Option<Request>>);

// SAFETY: `SFSpeechAudioBufferRecognitionRequest` is designed to receive audio from the microphone
// tap thread (`appendAudioPCMBuffer:`) while the main thread creates and ends it; the mutex
// serializes request transitions and keeps the request confined to the lock.
unsafe impl Send for Feed {}
// SAFETY: same as `Send`: all access goes through the mutex.
unsafe impl Sync for Feed {}

impl Default for Feed {
    fn default() -> Feed {
        Feed(Mutex::new(None))
    }
}

impl Feed {
    /// Routes subsequent audio buffers to `request`.
    pub fn set(&self, request: Request) {
        if let Ok(mut r) = self.0.lock() {
            *r = Some(request);
        }
    }

    /// Ends audio on the current request while keeping it installed.
    pub fn end_audio(&self) {
        if let Ok(r) = self.0.lock() {
            if let Some(r) = r.as_ref() {
                r.end_audio();
            }
        }
    }

    /// Closes and clears the current request.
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

/// Per-channel `f32` audio samples from a microphone buffer.
pub struct Frames<'a> {
    data: *const *mut f32,
    stride: usize,
    len: usize,
    channels: usize,
    _buffer: PhantomData<&'a AnyObject>,
}

impl Frames<'_> {
    /// Extracts frames from `buffer` (an `f32` `AVAudioPCMBuffer`), if non-empty.
    ///
    /// # Safety
    /// `buffer` must be an `f32` `AVAudioPCMBuffer`.
    unsafe fn of(buffer: &AnyObject, fallback_channels: usize) -> Option<Frames<'_>> {
        // SAFETY: properties on `AVAudioPCMBuffer` and `AVAudioFormat`.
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

    /// Sample `i` of channel `c`.
    pub fn sample(&self, c: usize, i: usize) -> f32 {
        assert!(c < self.channels && i < self.len, "muestra fuera del búfer");
        // SAFETY: bounds-checked above; when interleaved (`stride > 1`), all samples live in
        // channel 0; otherwise each channel has its own buffer of `len` samples.
        unsafe {
            if self.stride > 1 {
                *(*self.data).add(i * self.stride + c)
            } else {
                *(*self.data.add(c)).add(i)
            }
        }
    }
}

/// Microphone wrapper around `AVAudioEngine` and its input node.
pub struct Mic(Retained<AnyObject>);

impl Mic {
    /// Opens the system audio input, returning its channel count and sample rate. Returns `None`
    /// if no microphone is available (its format is empty, and installing a tap would throw an
    /// Objective-C exception).
    pub fn open() -> Option<(Mic, u32, f64)> {
        let cls = class(c"AVAudioEngine")?;
        // SAFETY: methods on `AVAudioEngine`, `AVAudioInputNode`, and `AVAudioFormat` with matching types.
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

    /// Installs the audio tap. `pick` runs on the audio thread for each buffer and selects which
    /// channel carries voice: with multiple channels, only that channel is forwarded (as mono) to
    /// `feed`; with one channel, the buffer is forwarded as-is. Fails if the mic disconnected since `open`.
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
            // SAFETY: `AVAudioEngine` passes an `AVAudioPCMBuffer` in the input format (`chans`
            // `f32` channels) valid for the duration of the callback.
            let Some(buffer) = (unsafe { buffer.as_ref() }) else { return };
            // SAFETY: same as above.
            let Some(frames) = (unsafe { Frames::of(buffer, chans) }) else { return };
            let c = pick(&frames);
            // SAFETY: allocates a new mono (`f32`) `AVAudioPCMBuffer` with capacity for `len`
            // samples and writes the selected channel into it.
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
        // SAFETY: the input node of an `AVAudioEngine` is an `AVAudioNode`; everything captured
        // by the block is safe on the audio thread (`Send + Sync`, request behind mutex, format
        // read-only).
        unsafe {
            let input: Option<Retained<AnyObject>> = msg_send![&*self.0, inputNode];
            install_tap(&*input.ok_or("inputNode")?, &tap)
        }
    }

    /// Starts the microphone. Implicitly prepares the engine; `prepare` is not called separately
    /// because it cannot report errors.
    pub fn start(&self) -> Result<(), String> {
        // SAFETY: method on `AVAudioEngine`.
        let started: Result<(), Retained<NSError>> = unsafe { msg_send![&*self.0, startAndReturnError: _] };
        started.map_err(|e| e.localizedDescription().to_string())
    }

    /// Removes the tap and stops the microphone.
    pub fn stop(&self) {
        // SAFETY: methods on `AVAudioEngine` and `AVAudioInputNode`.
        unsafe {
            let input: Option<Retained<AnyObject>> = msg_send![&*self.0, inputNode];
            if let Some(input) = input {
                let _: () = msg_send![&*input, removeTapOnBus: 0usize];
            }
            let _: () = msg_send![&*self.0, stop];
        }
    }
}

/// Tap callback signature receiving the `AVAudioPCMBuffer` and its `AVAudioTime`.
type Tap = dyn Fn(*mut AnyObject, *mut AnyObject);

/// Installs `tap` on `node`'s output. The selector that returns the error is new in macOS 27. The
/// previous one throws an Objective-C exception (if the mic is gone, for example), which Rust
/// cannot catch: `tap.m` does.
///
/// # Safety
/// `node` must be an `AVAudioNode` and `tap` must be safe to call from any thread.
unsafe fn install_tap(node: &AnyObject, tap: &RcBlock<Tap>) -> Result<(), String> {
    let none: Option<&AnyObject> = None;
    // SAFETY: guaranteed by caller. `error` points to an autoreleased `NSError` or null.
    unsafe {
        if !msg_send![node, respondsToSelector: objc2::sel!(installTapOnBus:bufferSize:format:error:block:)] {
            return install_tap_before_27(node, tap);
        }
        let mut error: *mut NSError = std::ptr::null_mut();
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

/// # Safety
/// Same as `install_tap`.
unsafe fn install_tap_before_27(node: &AnyObject, tap: &RcBlock<Tap>) -> Result<(), String> {
    extern "C" {
        fn midterm_install_tap(node: *const AnyObject, frames: u32, tap: *const c_void) -> *mut NSString;
    }
    // SAFETY: guaranteed by caller. A block is passed by pointer, and the reason is an autoreleased
    // string or null.
    let reason = unsafe { midterm_install_tap(node, 1024, std::ptr::from_ref(&**tap).cast()).as_ref() };
    reason.map_or(Ok(()), |reason| Err(reason.to_string()))
}

/// Single-channel `f32` audio format at `rate` Hz.
fn mono_format(rate: f64) -> Option<Retained<AnyObject>> {
    // SAFETY: `AVAudioFormat` initializer called with matching types.
    unsafe {
        let a: Allocated<AnyObject> = msg_send![class(c"AVAudioFormat")?, alloc];
        msg_send![a, initStandardFormatWithSampleRate: rate, channels: 1u32]
    }
}

/// Testing helper: streams audio from `path` into `feed` in real time, followed by silence, while
/// `alive` is true. `samples` receives the first channel's samples for each chunk.
pub fn feed_file(path: &Path, feed: Arc<Feed>, alive: Arc<AtomicBool>, samples: impl Fn(&[f32]) + Send + 'static) {
    let Some(path) = path.to_str().map(str::to_string) else { return };
    std::thread::spawn(move || {
        let (Some(url_cls), Some(file_cls), Some(pcm)) =
            (class(c"NSURL"), class(c"AVAudioFile"), class(c"AVAudioPCMBuffer"))
        else {
            return;
        };
        // SAFETY: `NSURL`, `AVAudioFile`, `AVAudioFormat`, and `AVAudioPCMBuffer` methods called
        // with matching types; buffers hold 1024 frames in the file's `f32` processing format.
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

    /// Without touching the microphone: installs the tap on a mixer node.
    #[test]
    fn a_tap_that_cannot_be_installed_is_an_error_not_an_exception() {
        let new = |name| -> Retained<AnyObject> {
            // SAFETY: zero-argument initializers.
            unsafe { msg_send![class(name).unwrap(), new] }
        };
        let (engine, node) = (new(c"AVAudioEngine"), new(c"AVAudioMixerNode"));
        let tap: RcBlock<Tap> = RcBlock::new(|_: *mut AnyObject, _: *mut AnyObject| {});
        // SAFETY: valid node with a no-op block.
        let installs: [&dyn Fn() -> Result<(), String>; 2] =
            unsafe { [&|| install_tap(&node, &tap), &|| install_tap_before_27(&node, &tap)] };
        // Not attached to any engine yet.
        assert!(installs.iter().all(|install| install().is_err()));
        // SAFETY: method on `AVAudioEngine`.
        unsafe {
            let _: () = msg_send![&*engine, attachNode: &*node];
        }
        for install in installs {
            install().unwrap();
            // Only one tap can be installed per bus.
            assert!(install().is_err());
            // SAFETY: method on `AVAudioNode`.
            unsafe {
                let _: () = msg_send![&*node, removeTapOnBus: 0usize];
            }
        }
    }
}
