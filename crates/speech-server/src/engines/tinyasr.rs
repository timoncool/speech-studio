//! TinyASR target: dkaraush/tinyasr@39021c5372df3d311c9968583c60331e03ab097b.

use libloading::Library;
use std::ffi::{c_char, c_int, CStr, CString};
use std::ptr::NonNull;
use serde_json::Value;

enum Models {}
enum Session {}

struct Api10 {
    version: unsafe extern "C" fn() -> u32,
    load: unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut c_char, usize) -> *mut Models,
    free: unsafe extern "C" fn(*mut Models),
    session_new: unsafe extern "C" fn(*const Models, *const c_char, Option<unsafe extern "C" fn() -> f64>,
        u32, c_int, *mut c_char, usize) -> *mut Session,
    session_push: unsafe extern "C" fn(*mut Session, *const f32, usize) -> *const c_char,
    session_finish: unsafe extern "C" fn(*mut Session) -> *const c_char,
    session_free: unsafe extern "C" fn(*mut Session),
}

// The streaming fixture is not evidence of the full pinned header's ABI.
const VERIFIED_RESOLVER: Option<unsafe fn(&Library) -> Result<(Api10, OpenFile), String>> = None;

pub(crate) fn file_contract_verified() -> bool {
    VERIFIED_RESOLVER.is_some()
}

// Normalized by the pinned event decoder, not a declaration of the native JSON layout.
pub(crate) enum LiveEvent {
    Partial { open: String, tail: String },
    Commit { first: usize, words: Vec<String> },
    Replace(Vec<String>),
    Eou,
}

#[derive(Clone, Copy)]
pub(crate) struct LiveDecoder {
    // Newly emitted words must belong to this turn's sample range, not a previous speaker.
    pub decode: fn(Vec<Value>, std::ops::Range<u64>) -> Result<Vec<LiveEvent>, &'static str>,
    pub markup: bool,
}

const VERIFIED_EVENTS: Option<LiveDecoder> = None;

pub(crate) fn live_decoder() -> Result<LiveDecoder, &'static str> {
    VERIFIED_RESOLVER.and(VERIFIED_EVENTS).ok_or("live_resolver_unverified")
}

pub(crate) fn live_candidate() -> Value {
    let mut row = crate::components::capabilities::route("tinyasr", "tinyasr",
        crate::app::component_sessions::tinyasr::FILE_MODEL, "asr", acpp_server::Mode::Streaming, false);
    row["languages"] = serde_json::json!(FILE_LANGUAGES);
    row["planned_backend"] = "cpu".into();
    let reason = live_decoder().err().unwrap_or("probe_required");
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

// Rust side of the resolver: no assumptions about C event layout or pointer ownership.
type OpenFile = for<'a> fn(&'a mut Runtime, &str) -> Result<Box<dyn File10 + 'a>, &'static str>;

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

impl Runtime {
    pub(crate) fn file(&mut self, language: &str) -> Result<Box<dyn File10 + '_>, &'static str> {
        if !FILE_LANGUAGES.contains(&language) {
            return Err("invalid_language");
        }
        let open = self.open_file.ok_or("missing_contract")?;
        open(self, language)
    }
}

pub(crate) struct Runtime<L = Library> {
    models: NonNull<Models>,
    api: Api10,
    open_file: Option<OpenFile>,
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
    let mut opener = None;
    let mut runtime = open_cpu_with(expected, installed, verified, asr, vad, || {
        let resolve = VERIFIED_RESOLVER.ok_or("tinyasr_header_unverified")?;
        let library = load()?;
        let (api, file) = unsafe { resolve(&library)? };
        opener = Some(file);
        Ok((library, api))
    })?;
    runtime.open_file = opener;
    Ok(runtime)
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
        Ok(Self { models, api, open_file: None, _library: library })
    }

    pub(crate) fn session(&mut self, language: &str) -> Result<Recognition<'_>, String> {
        if language.is_empty() || language.contains(',') || language.contains(char::is_whitespace)
            || language.eq_ignore_ascii_case("auto") {
            return Err("expected one TinyASR language code".into());
        }
        let language = CString::new(language).map_err(|e| e.to_string())?;
        let mut error = [0u8; 512];
        let session = unsafe {
            (self.api.session_new)(self.models.as_ptr(), language.as_ptr(), None, 0, 0,
                error.as_mut_ptr().cast(), error.len())
        };
        let session = NonNull::new(session).ok_or_else(|| native_error("tinyasr_session_new", &error))?;
        Ok(Recognition { session, api: &self.api })
    }
}

pub(crate) struct Recognition<'a> {
    session: NonNull<Session>,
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
