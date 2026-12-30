use super::*;

#[test]
fn installer_attestation_cannot_substitute_for_the_pinned_header() {
    let attempts = std::cell::Cell::new(0);
    for _ in 0..2 {
        let result = unsafe {
            open_cpu("cpu-a", Some("cpu-a"), true, b"asr", b"vad", || {
                attempts.set(attempts.get() + 1);
                Err("unexpected access to unverified/tinyasr.dll".into())
            })
        };
        assert_eq!(result.err().as_deref(), Some("tinyasr_header_unverified"));
    }
    assert_eq!(attempts.get(), 0);
}

#[test]
fn matching_generation_alone_does_not_authorize_loading() {
    for _ in 0..2 {
        let result = unsafe { open_cpu("cpu-a", Some("cpu-a"), false, b"asr", b"vad", || panic!("DLL load")) };
        assert_eq!(result.err().as_deref(), Some("library_unverified"));
    }
}

#[test]
fn incomplete_pack_is_rejected() {
    assert_eq!(admit("", None, true, b"a", b"v"), Err("artifact_missing"));
    assert_eq!(admit("a", Some("a"), true, b"", b"v"), Err("artifact_missing"));
    assert_eq!(admit("a", Some("a"), true, b"a", b""), Err("artifact_missing"));
    let result = unsafe { open_cpu("cpu-a", None, true, b"a", b"v", || panic!("DLL load")) };
    assert_eq!(result.err().as_deref(), Some("artifact_missing"));
}

#[test]
fn replaced_pack_is_rejected_before_loading() {
    let result = unsafe { open_cpu("cpu-a", Some("cpu-b"), true, b"a", b"v", || panic!("DLL load")) };
    assert_eq!(result.err().as_deref(), Some("generation_changed"));
}

thread_local! {
    static TRACE: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn record(event: &'static str) {
    TRACE.with_borrow_mut(|trace| trace.push(event));
}

struct Module;

impl Drop for Module {
    fn drop(&mut self) { record("unload"); }
}

extern "C" fn version() -> u32 { 10 }

unsafe extern "C" fn load(
    asr: *const u8, n: usize, vad: *const u8, m: usize, error: *mut c_char, len: usize,
) -> *mut Models {
    record("load");
    if unsafe { std::slice::from_raw_parts(asr, n) == b"asr" && std::slice::from_raw_parts(vad, m) == b"vad" } {
        return Box::into_raw(Box::new(1u8)).cast();
    }
    if len >= 4 {
        unsafe { error.copy_from_nonoverlapping(c"bad".as_ptr(), 4) };
    }
    std::ptr::null_mut()
}

unsafe extern "C" fn free(models: *mut Models) {
    record("free");
    unsafe { drop(Box::from_raw(models.cast::<u8>())) };
}

unsafe extern "C" fn session_new(
    models: *const Models, language: *const c_char, clock: Option<unsafe extern "C" fn() -> f64>,
    beam: u32, low_cpu: c_int, error: *mut c_char, len: usize,
) -> *mut Session {
    record("new");
    if !models.is_null() && unsafe { CStr::from_ptr(language) } == c"uz-Cyrl"
        && clock.is_none() && beam == 0 && low_cpu == 0 {
        return Box::into_raw(Box::new(0u8)).cast();
    }
    if len >= 5 {
        unsafe { error.copy_from_nonoverlapping(c"lang".as_ptr(), 5) };
    }
    std::ptr::null_mut()
}

unsafe extern "C" fn push(session: *mut Session, pcm: *const f32, n: usize) -> *const c_char {
    record("push");
    if unsafe { std::slice::from_raw_parts(pcm, n) } != [-1.0, 0.5, 1.0] {
        return std::ptr::null();
    }
    unsafe { *session.cast::<u8>() = 1 };
    cr#"[{"type":"partial"}]"#.as_ptr()
}

unsafe extern "C" fn finish(session: *mut Session) -> *const c_char {
    record("finish");
    if unsafe { *session.cast::<u8>() } == 0 {
        return c"{}".as_ptr();
    }
    cr#"[{"type":"commit","words":[]}]"#.as_ptr()
}

unsafe extern "C" fn session_free(session: *mut Session) {
    record("session_free");
    unsafe { drop(Box::from_raw(session.cast::<u8>())) };
}

fn table() -> Api10 {
    Api10 { version, load, free, session_new, session_push: push, session_finish: finish, session_free }
}

pub(crate) fn probe(key: &str, asr: &[u8], vad: &[u8], abi: u32) -> Result<(), String> {
    extern "C" fn old() -> u32 { 9 }
    open_cpu_with(key, Some(key), true, asr, vad, || {
        let api = match abi {
            10 => table(),
            9 => Api10 { version: old, ..table() },
            _ => return Err("missing TinyASR exports".into()),
        };
        Ok((Module, api))
    }).map(drop)
}

#[test]
fn streams_one_language_and_releases_in_reverse_order() {
    let mut runtime = Runtime::load(Module, table(), b"asr", b"vad").unwrap();
    for language in ["", "auto", "en,ru", "ru en", "ru\0"] {
        assert!(runtime.session(language).is_err());
    }
    let mut session = runtime.session("uz-Cyrl").unwrap();
    for pcm in [&[][..], &[f32::NAN], &[1.01], &[f32::NEG_INFINITY]] {
        assert!(session.push_mono_16khz(pcm).is_err());
    }
    let partial = session.push_mono_16khz(&[-1.0, 0.5, 1.0]).unwrap();
    let committed = session.finish().unwrap();
    drop(runtime);
    assert_eq!(partial[0]["type"], "partial");
    assert_eq!(committed[0]["type"], "commit");
    assert_eq!(TRACE.take(), ["load", "new", "push", "finish", "session_free", "free", "unload"]);
}

#[test]
fn version_and_model_errors_unload_without_freeing_null() {
    extern "C" fn old() -> u32 { 9 }
    let wrong = Api10 { version: old, ..table() };
    assert!(Runtime::load(Module, wrong, b"asr", b"vad").err().unwrap().contains("got 9"));
    assert!(Runtime::load(Module, table(), b"asr", b"broken").err().unwrap().contains("bad"));
    assert_eq!(TRACE.take(), ["unload", "load", "unload"]);
}

#[test]
fn native_session_and_event_errors_preserve_cleanup() {
    let mut runtime = Runtime::load(Module, table(), b"asr", b"vad").unwrap();
    assert!(runtime.session("xx").err().unwrap().contains("failed: lang"));
    let mut session = runtime.session("uz-Cyrl").unwrap();
    assert!(session.push_mono_16khz(&[0.0]).unwrap_err().contains("null"));
    drop(session);
    assert!(runtime.session("uz-Cyrl").unwrap().finish().is_err());
    drop(runtime);
    assert_eq!(TRACE.take(), ["load", "new", "new", "push", "session_free", "new", "finish",
        "session_free", "free", "unload"]);
}
