use super::*;

#[test]
fn verified_pack_requires_an_actual_runtime_and_preserves_loader_error() {
    let attempts = std::cell::Cell::new(0);
    for _ in 0..2 {
        let result = unsafe {
            open_cpu("cpu-a", Some("cpu-a"), true, b"asr", b"vad", || {
                attempts.set(attempts.get() + 1);
                Err("missing pinned runtime".into())
            })
        };
        assert_eq!(result.err().as_deref(), Some("missing pinned runtime"));
    }
    assert_eq!(attempts.get(), 2);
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
    if !models.is_null() && [c"uz-Cyrl", c"ru"].contains(&unsafe { CStr::from_ptr(language) })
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

extern "C" fn lang_count(_: *const Models) -> u32 { 5 }

extern "C" fn lang(_: *const Models, i: u32) -> *const c_char {
    [c"en", c"ru", c"uk", c"uz-Cyrl", c"xx"].get(i as usize)
        .map_or(std::ptr::null(), |language| language.as_ptr())
}

extern "C" fn set_threads(_: *mut Models, _: u32) {}

#[derive(Default)]
struct FakeFile {
    samples: usize,
    final_piece: u8,
}

unsafe extern "C" fn file_new(
    models: *const Models, language: *const c_char, beam: u32, _: *mut c_char, _: usize,
) -> *mut File {
    record("file_new");
    if models.is_null() || unsafe { CStr::from_ptr(language) } != c"ru" || beam != 0 {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::<FakeFile>::default()).cast()
}

unsafe extern "C" fn file_push(file: *mut File, _: *const f32, n: usize) {
    record("file_push");
    unsafe { (*file.cast::<FakeFile>()).samples += n };
}

unsafe extern "C" fn file_finish(file: *mut File) {
    record("file_finish");
    unsafe { (*file.cast::<FakeFile>()).final_piece = 1 };
}

unsafe extern "C" fn file_position(file: *const File) -> f32 {
    unsafe { (*file.cast::<FakeFile>()).samples as f32 / 16_000.0 }
}

unsafe extern "C" fn file_next(file: *mut File) -> *const c_char {
    record("file_next");
    let state = unsafe { &mut *file.cast::<FakeFile>() };
    match state.final_piece {
        1 => {
            state.final_piece += 1;
            cr#"[{"text":"Hello","start":0.125,"end":0.25},{"text":",","join":true,"start":0.25,"end":0.25}]"#.as_ptr()
        }
        2 => {
            state.final_piece += 1;
            cr#"[{"text":"world!","start":0.5,"end":0.75}]"#.as_ptr()
        }
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn file_free(file: *mut File) {
    record("file_free");
    unsafe { drop(Box::from_raw(file.cast::<FakeFile>())) };
}

fn table() -> Api10 {
    Api10 { version, load, free, lang_count, lang, set_threads,
        file_new, file_push, file_next, file_finish, file_position, file_free,
        session_new, session_push: push, session_finish: finish, session_free }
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

#[test]
fn file_drains_native_pieces_and_releases_before_the_model() {
    let mut runtime = Runtime::load(Module, table(), b"asr", b"vad").unwrap();
    assert_eq!(runtime.file("auto").err(), Some("invalid_language"));
    assert_eq!(runtime.file("en").err(), Some("recognition_failed"));
    let mut file = runtime.file("ru").unwrap();
    assert_eq!(file.file_push(&[f32::NAN]), Err("invalid_audio"));
    file.file_push(&[0.0; 16_000]).unwrap();
    assert!(matches!(file.file_next(), Ok(Some(FileEvent::Progress(16_000)))));
    assert!(file.file_next().unwrap().is_none());
    file.file_finish().unwrap();
    assert_eq!(file.file_push(&[0.0]), Err("session_closed"));
    assert_eq!(file.file_finish(), Err("session_closed"));
    for (text, start, end) in [("Hello,", 0.125, 0.25), ("world!", 0.5, 0.75)] {
        let Some(FileEvent::FullContext(segment)) = file.file_next().unwrap() else { panic!() };
        assert_eq!((segment.text.as_str(), segment.start, segment.end), (text, start, end));
        assert_eq!(segment.words.len(), 1);
        let word = &segment.words[0];
        assert_eq!((word.word.as_str(), word.start, word.end), (text, start, end));
    }
    assert!(file.file_next().unwrap().is_none());
    drop(file);
    drop(runtime);
    assert_eq!(TRACE.take(), ["load", "file_new", "file_new", "file_push", "file_next", "file_finish",
        "file_next", "file_next", "file_next", "file_free", "free", "unload"]);
}

#[test]
fn full_context_uses_the_same_model_without_closing_the_stream() {
    let mut runtime = Runtime::load(Module, table(), b"asr", b"vad").unwrap();
    let mut session = runtime.session("ru").unwrap();
    session.push_mono_16khz(&[-1.0, 0.5, 1.0]).unwrap();
    let segments = session.full_context("ru", &[0.0; 16_001]).unwrap();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[1].words[0].start, 0.5);
    assert_eq!(session.finish().unwrap()[0]["type"], "commit");
    drop(runtime);
    assert_eq!(TRACE.take(), [
        "load", "new", "push", "file_new", "file_push", "file_next", "file_push", "file_next",
        "file_finish", "file_next", "file_next", "file_next", "file_free", "finish", "session_free", "free", "unload",
    ]);
}

#[test]
fn rejects_invalid_native_data_and_frees_a_failed_file() {
    let mut runtime = Runtime::load(Module, table(), b"asr", b"vad").unwrap();
    let mut file = runtime.file("ru").unwrap();
    file.file_push(&[0.0]).unwrap();
    file.file_finish().unwrap();
    assert!(matches!(file.file_next(), Ok(Some(FileEvent::Progress(1)))));
    assert!(matches!(file.file_next(), Err("invalid_segment")));
    drop(file);
    drop(runtime);
    assert!(TRACE.take().ends_with(&["file_free", "free", "unload"]));
    let decode = live_decoder().decode;
    for raw in [
        r#"{"type":"partial","tail":[]}"#,
        r#"{"type":"commit","words":[{"text":"bad","start":0.6,"end":0.2}]}"#,
        r#"{"type":"commit","words":[{"text":"bad","start":0,"end":99}]}"#,
        r#"{"type":"eou","at":0.2,"p":3}"#,
        r#"{"type":"language","lang":"en"}"#,
    ] {
        assert!(decode(vec![serde_json::from_str(raw).unwrap()], 0..16_000).is_err());
    }
}
