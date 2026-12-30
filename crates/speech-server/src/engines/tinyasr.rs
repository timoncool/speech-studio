//! Telegram TinyASR, dkaraush/tinyasr API 10 (c2e03f26442ab2e4b9e14c3919a85eede2f86d84).

use libloading::Library;
use std::ffi::{c_char, c_int, CStr, CString};
use std::ptr::NonNull;
use serde_json::Value;
use crate::app::component_sessions::JobSnapshot;

thread_local! {
    static COMPONENTS: std::cell::RefCell<Option<JobSnapshot>> = const { std::cell::RefCell::new(None) };
}

// Inventory and microphone requests have a pinned generation, but no job controller.
pub(crate) fn with_components<T>(snapshot: &JobSnapshot, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<JobSnapshot>);
    impl Drop for Restore {
        fn drop(&mut self) { COMPONENTS.replace(self.0.take()); }
    }
    let _restore = Restore(COMPONENTS.replace(Some(snapshot.clone())));
    run()
}

pub(crate) fn components() -> Option<JobSnapshot> {
    crate::jobs::current_components().or_else(|| COMPONENTS.with_borrow(Clone::clone))
}

enum Models {}
enum Session {}
enum File {}

mod native;
mod choice;
pub(crate) mod dictation;
pub(crate) use choice::{Choice, snapshot};
use native::NativeFile;

struct Api10 {
    version: unsafe extern "C" fn() -> u32,
    load: unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut c_char, usize) -> *mut Models,
    lang_count: unsafe extern "C" fn(*const Models) -> u32,
    lang: unsafe extern "C" fn(*const Models, u32) -> *const c_char,
    set_threads: unsafe extern "C" fn(*mut Models, u32),
    file_new: unsafe extern "C" fn(*const Models, *const c_char, u32, *mut c_char, usize) -> *mut File,
    file_push: unsafe extern "C" fn(*mut File, *const f32, usize),
    file_next: unsafe extern "C" fn(*mut File) -> *const c_char,
    file_position: unsafe extern "C" fn(*const File) -> f32,
    file_finish: unsafe extern "C" fn(*mut File),
    file_free: unsafe extern "C" fn(*mut File),
    free: unsafe extern "C" fn(*mut Models),
    session_new: unsafe extern "C" fn(*const Models, *const c_char, Option<unsafe extern "C" fn() -> f64>,
        u32, c_int, *mut c_char, usize) -> *mut Session,
    session_push: unsafe extern "C" fn(*mut Session, *const f32, usize) -> *const c_char,
    session_finish: unsafe extern "C" fn(*mut Session) -> *const c_char,
    session_free: unsafe extern "C" fn(*mut Session),
}

pub(crate) enum LiveEvent {
    Partial { open: String, tail: String },
    Commit(Vec<dub_asr::Word>),
    Replace(Vec<dub_asr::Word>),
    Eou,
}

#[derive(Clone, Copy)]
pub(crate) struct LiveDecoder {
    // Newly emitted words must belong to this turn's sample range, not a previous speaker.
    pub decode: fn(Vec<Value>, std::ops::Range<u64>) -> Result<Vec<LiveEvent>, &'static str>,
    pub markup: bool,
}

pub(crate) fn live_decoder() -> LiveDecoder {
    // This pack has no tinypar model.
    LiveDecoder { decode: native::decode, markup: false }
}

pub(crate) fn live_candidate() -> Value {
    let mut row = crate::components::capabilities::route("tinyasr", "tinyasr",
        crate::app::component_sessions::tinyasr::FILE_MODEL, "asr", acpp_server::Mode::Streaming, false);
    row["languages"] = serde_json::json!(FILE_LANGUAGES);
    row["planned_backend"] = "cpu".into();
    let reason = crate::app::component_sessions::tinyasr::file_reason();
    row["reason"] = reason.into();
    row["live_reason"] = reason.into();
    row["live_stage"] = Value::Null;
    row
}

pub(crate) fn live_language(language: &str) -> Result<(), &'static str> {
    match language {
        "ru" | "en" | "uk" => Ok(()),
        _ => Err("unsupported_language"),
    }
}

pub(crate) enum FileEvent {
    Progress(usize),
    FullContext(dub_asr::Segment),
}

pub(crate) trait File10 {
    fn file_push(&mut self, samples: &[f32]) -> Result<(), &'static str>;
    fn file_next(&mut self) -> Result<Option<FileEvent>, &'static str>;
    fn file_finish(&mut self) -> Result<(), &'static str>;
}

impl dyn File10 + '_ {
    // Listening supplies a mono 16 kHz WAV, including for Quick and watched files.
    pub(crate) fn transcribe(&mut self, path: &std::path::Path, cancelled: &dyn Fn() -> bool)
        -> Result<Vec<dub_asr::Segment>, &'static str>
    {
        let mut wav = hound::WavReader::open(path).map_err(|_| "invalid_audio")?;
        let spec = wav.spec();
        if spec.channels != 1 || spec.sample_rate != 16_000 { return Err("invalid_audio"); }
        let total = wav.duration() as usize;
        let mut samples: Box<dyn Iterator<Item = Result<f32, hound::Error>> + '_> =
            match (spec.sample_format, spec.bits_per_sample) {
                (hound::SampleFormat::Int, 16) => Box::new(wav.samples::<i16>()
                    .map(|sample| sample.map(|value| f32::from(value) / 32768.0))),
                (hound::SampleFormat::Float, 32) => Box::new(wav.samples::<f32>()),
                _ => return Err("invalid_audio"),
            };
        let mut segments: Vec<dub_asr::Segment> = Vec::new();
        let mut progress = 0;
        let mut position = 0;
        let mut chunk = Vec::with_capacity(16_000);
        loop {
            if cancelled() { return Err("cancelled"); }
            let finishing = position == total;
            if finishing {
                self.file_finish()?;
            } else {
                chunk.clear();
                for sample in samples.by_ref().take(16_000) {
                    let value = sample.map_err(|_| "invalid_audio")?;
                    if !(-1.0..=1.0).contains(&value) { return Err("invalid_audio"); }
                    chunk.push(value);
                }
                if chunk.is_empty() || chunk.len() > total - position { return Err("invalid_audio"); }
                if cancelled() { return Err("cancelled"); }
                self.file_push(&chunk)?;
                position += chunk.len();
            }
            loop {
                if cancelled() { return Err("cancelled"); }
                let event = self.file_next()?;
                if cancelled() { return Err("cancelled"); }
                match event {
                    None => break,
                    Some(FileEvent::Progress(sample)) => {
                        if sample < progress || sample > position { return Err("invalid_progress"); }
                        progress = sample;
                    }
                    Some(FileEvent::FullContext(segment)) => {
                        if !segment.start.is_finite() || !segment.end.is_finite()
                            || segment.start < 0.0 || segment.end <= segment.start
                            || segment.end > position as f64 / 16_000.0 || segment.text.trim().is_empty()
                            || segments.last().is_some_and(|last| segment.start < last.start)
                            || segment.words.iter().any(|word| !word.start.is_finite() || !word.end.is_finite()
                                || word.start < segment.start || word.end < word.start || word.end > segment.end)
                        {
                            return Err("invalid_segment");
                        }
                        segments.push(segment);
                    }
                }
            }
            if finishing {
                return Ok(segments);
            }
        }
    }
}

pub(crate) const FILE_LANGUAGES: [&str; 3] = ["en", "ru", "uk"];

impl<L> Runtime<L> {
    pub(crate) fn file(&mut self, language: &str) -> Result<Box<dyn File10 + '_>, &'static str> {
        if language.is_empty() || !self.has_language(language) {
            return Err("invalid_language");
        }
        Ok(Box::new(NativeFile::open(&self.api, self.models, language)?))
    }
}

pub(crate) struct Runtime<L = Library> {
    models: NonNull<Models>,
    api: Api10,
    _library: L,
}

impl<L> Drop for Runtime<L> {
    fn drop(&mut self) {
        unsafe { (self.api.free)(self.models.as_ptr()) }
    }
}

fn admit(expected: &str, installed: Option<&str>, verified: bool, asr: &[u8], vad: &[u8]) -> Result<(), &'static str> {
    if installed.is_some_and(|generation| generation != expected) {
        return Err("generation_changed");
    }
    if installed.is_none() || expected.is_empty() || asr.is_empty() || vad.is_empty() {
        return Err("artifact_missing");
    }
    if !verified {
        return Err("library_unverified");
    }
    Ok(())
}

/// # Safety
/// Only the trusted installer may attest the complete CPU pack. The deferred loader must
/// open that same pinned generation (including dependencies), never a caller-supplied path.
pub(crate) unsafe fn open_cpu(
    expected: &str, installed: Option<&str>, verified: bool, asr: &[u8], vad: &[u8],
    load: impl FnOnce() -> Result<Library, String>,
) -> Result<Runtime, String> {
    open_cpu_with(expected, installed, verified, asr, vad, || {
        let library = load()?;
        let api = unsafe { Api10::resolve(&library)? };
        Ok((library, api))
    })
}

fn open_cpu_with<L>(
    expected: &str, installed: Option<&str>, verified: bool, asr: &[u8], vad: &[u8],
    resolve: impl FnOnce() -> Result<(L, Api10), String>,
) -> Result<Runtime<L>, String> {
    admit(expected, installed, verified, asr, vad)?;
    let (library, api) = resolve()?;
    Runtime::load(library, api, asr, vad)
}

fn native_error(operation: &str, error: &[u8]) -> String {
    let end = error.iter().position(|&byte| byte == 0).unwrap_or(error.len());
    format!("{operation} failed: {}", String::from_utf8_lossy(&error[..end]))
}

impl<L> Runtime<L> {
    fn load(library: L, api: Api10, asr: &[u8], vad: &[u8]) -> Result<Self, String> {
        let version = unsafe { (api.version)() };
        if version != 10 {
            return Err(format!("tinyasr_version: expected 10, got {version}"));
        }
        let mut error = [0u8; 512];
        let models = unsafe {
            (api.load)(asr.as_ptr(), asr.len(), vad.as_ptr(), vad.len(), error.as_mut_ptr().cast(), error.len())
        };
        let models = NonNull::new(models).ok_or_else(|| native_error("tinyasr_load", &error))?;
        let runtime = Self { models, api, _library: library };
        let threads = std::thread::available_parallelism().map_err(|e| e.to_string())?.get();
        unsafe { (runtime.api.set_threads)(models.as_ptr(), threads as u32) };
        Ok(runtime)
    }

    fn has_language(&self, language: &str) -> bool {
        let count = unsafe { (self.api.lang_count)(self.models.as_ptr()) };
        (0..count).any(|index| {
            let code = unsafe { (self.api.lang)(self.models.as_ptr(), index) };
            if code.is_null() { return false; }
            let Ok(code) = unsafe { CStr::from_ptr(code) }.to_str() else { return false; };
            let code = code.replace('_', "-");
            code.eq_ignore_ascii_case(&language.replace('_', "-"))
                || code.split_once('-').is_some_and(|(base, _)| base.eq_ignore_ascii_case(language))
        })
    }

    pub(crate) fn session(&mut self, language: &str) -> Result<Recognition<'_>, String> {
        if language.is_empty() || language.contains(',') || language.contains(char::is_whitespace)
            || language.eq_ignore_ascii_case("auto") {
            return Err("expected one TinyASR language code".into());
        }
        if !self.has_language(language) {
            return Err(format!("unsupported TinyASR language: {language}"));
        }
        let language = CString::new(language).map_err(|e| e.to_string())?;
        let mut error = [0u8; 512];
        let session = unsafe {
            (self.api.session_new)(self.models.as_ptr(), language.as_ptr(), None, 0, 0,
                error.as_mut_ptr().cast(), error.len())
        };
        let session = NonNull::new(session).ok_or_else(|| native_error("tinyasr_session_new", &error))?;
        Ok(Recognition { session, api: &self.api, models: self.models })
    }
}

pub(crate) struct Recognition<'a> {
    session: NonNull<Session>,
    models: NonNull<Models>,
    api: &'a Api10,
}

impl Drop for Recognition<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.session_free)(self.session.as_ptr()) }
    }
}

impl Recognition<'_> {
    // The native event buffer expires on the next session call.
    unsafe fn events(raw: *const c_char) -> Result<Vec<Value>, String> {
        if raw.is_null() {
            return Err("TinyASR returned null events".into());
        }
        serde_json::from_slice(unsafe { CStr::from_ptr(raw) }.to_bytes())
            .map_err(|e| format!("invalid TinyASR events: {e}"))
    }

    pub(crate) fn push_mono_16khz(&mut self, pcm: &[f32]) -> Result<Vec<Value>, String> {
        if pcm.is_empty() || pcm.iter().any(|sample| !(-1.0..=1.0).contains(sample)) {
            return Err("invalid TinyASR PCM".into());
        }
        unsafe { Self::events((self.api.session_push)(self.session.as_ptr(), pcm.as_ptr(), pcm.len())) }
    }

    pub(crate) fn finish(self) -> Result<Vec<Value>, String> {
        unsafe { Self::events((self.api.session_finish)(self.session.as_ptr())) }
    }
}

#[cfg(test)]
pub(crate) mod tests;
