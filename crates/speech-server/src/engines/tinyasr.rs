//! Streaming subset of include/tinyasr.h, dkaraush/tinyasr@39021c5372df3d311c9968583c60331e03ab097b.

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

impl Api10 {
    unsafe fn resolve(library: &Library) -> Result<Self, String> {
        macro_rules! symbol {
            ($name:literal) => {
                *unsafe { library.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|e| format!("{}: {e}", $name))?
            };
        }
        Ok(Self {
            version: symbol!("tinyasr_version"),
            load: symbol!("tinyasr_load"),
            free: symbol!("tinyasr_free"),
            session_new: symbol!("tinyasr_session_new"),
            session_push: symbol!("tinyasr_session_push"),
            session_finish: symbol!("tinyasr_session_finish"),
            session_free: symbol!("tinyasr_session_free"),
        })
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
        Ok(Self { models, api, _library: library })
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
