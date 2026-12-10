//! Qwen3-TTS: the Base talker (voice cloning, with or without the Russian stress adapter) on the audio.cpp server,
//! whose qwen3_tts backend reads the qwentts.cpp GGUF in place on the `cuda_perf` preset with a voice-prompt cache;
//! CustomVoice and VoiceDesign stay on qwentts.cpp's own C ABI (`qwen.h`, struct ABI 7), which the audio.cpp backend
//! does not read.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acpp_server::asset::Build;
use acpp_server::{Flow, Server, SpeechRequest, VoiceRef as ServerVoiceRef};
use libloading::Library;
use serde_json::{json, Map, Value};

pub use speech_engines::qwen::*;

#[cfg(windows)]
pub const LIBRARY: &str = "qwen.dll";
#[cfg(target_os = "linux")]
pub const LIBRARY: &str = "libqwen.so";
/// macOS: the CPU backend and Metal are linked into the library, so no device has a module beside it.
#[cfg(target_os = "macos")]
pub const LIBRARY: &str = "libqwen.dylib";
const ABI_VERSION: i32 = 7;
const STATUS_CANCELLED: i32 = -5;
/// The longest wait for the next piece of a phrase; the first one also waits for the Base talker to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);

#[repr(C)]
struct InitParams {
    abi_version: i32,
    talker_path: *const c_char,
    codec_path: *const c_char,
    use_fa: bool,
    clamp_fp16: bool,
    max_batch: i32,
    codec_chunk_sec: f32,
    device: *const c_char,
    lora_path: *const c_char,
    lora_scale: f32,
}

type ChunkFn = unsafe extern "C" fn(*const f32, i32, *mut c_void) -> bool;
type CancelFn = unsafe extern "C" fn(*mut c_void) -> bool;

#[repr(C)]
struct TtsParams {
    abi_version: i32,
    text: *const c_char,
    lang: *const c_char,
    instruct: *const c_char,
    speaker: *const c_char,
    ref_audio_24k: *const f32,
    ref_n_samples: i32,
    ref_text: *const c_char,
    seed: i64,
    max_new_tokens: i32,
    temperature: f32,
    top_k: i32,
    top_p: f32,
    repetition_penalty: f32,
    subtalker_temperature: f32,
    subtalker_top_k: i32,
    subtalker_top_p: f32,
    dump_dir: *const c_char,
    cancel: Option<CancelFn>,
    cancel_user_data: *mut c_void,
    on_chunk: Option<ChunkFn>,
    on_chunk_user_data: *mut c_void,
    ref_spk_emb: *const f32,
    ref_spk_dim: i32,
    ref_codes: *const i32,
    ref_t: i32,
}

#[repr(C)]
struct Audio {
    samples: *mut f32,
    n_samples: i32,
    sample_rate: i32,
    channels: i32,
}

/// Voice-clone conditioning the library extracts from a reference once: speaker embedding and codec codes.
#[repr(C)]
struct VoiceRef {
    ref_spk_emb: *mut f32,
    ref_spk_dim: i32,
    ref_codes: *mut i32,
    ref_t: i32,
    num_codebooks: i32,
}

#[repr(C)]
struct RawContext {
    _private: [u8; 0],
}

#[derive(Clone, Copy)]
struct Api {
    version: unsafe extern "C" fn() -> *const c_char,
    last_error: unsafe extern "C" fn() -> *const c_char,
    init_default: unsafe extern "C" fn(*mut InitParams),
    init: unsafe extern "C" fn(*const InitParams) -> *mut RawContext,
    free: unsafe extern "C" fn(*mut RawContext),
    tts_default: unsafe extern "C" fn(*mut TtsParams),
    synthesize: unsafe extern "C" fn(*mut RawContext, *const TtsParams, *mut Audio) -> i32,
    audio_free: unsafe extern "C" fn(*mut Audio),
    model_type: unsafe extern "C" fn(*const RawContext) -> *const c_char,
    extract_voice_ref: unsafe extern "C" fn(*mut RawContext, *const f32, i32, *mut VoiceRef) -> i32,
    voice_ref_free: unsafe extern "C" fn(*mut VoiceRef),
}

/// The library, loaded once and kept for the life of the process: ggml's static initialiser refuses a second load
/// at the address it had (its terminate handler would already be the one it installs), so freeing the library and
/// loading it again aborts the process. Its device backends are modules it loads beside itself as a device is first
/// used, so one library serves every device and a device change only reloads the model.
static LOADED: std::sync::Mutex<Option<(Library, Api)>> = std::sync::Mutex::new(None);

fn library(dir: &Path) -> Result<Api, String> {
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, api)) = loaded.as_ref() {
        return Ok(*api);
    }
    let path = dir.join(LIBRARY);
    // Loading the library the instant the disk or device is busy can fail transiently (LoadLibraryExW returns nothing
    // with no error of its own); a couple of backed-off retries recover it (#21). A missing dependency keeps failing
    // and is reported after the last try.
    let mut attempt = unsafe { Library::new(&path) };
    let mut wait = std::time::Duration::from_millis(250);
    for _ in 0..2 {
        match &attempt {
            Err(e) if format!("{e}").contains("LoadLibraryExW failed") => {
                tracing::warn!("qwen3-tts: library load failed, retrying in {} ms: {e}", wait.as_millis());
                std::thread::sleep(wait);
                wait *= 2;
                attempt = unsafe { Library::new(&path) };
            }
            _ => break,
        }
    }
    let lib = attempt.map_err(|e| format!("{}: {e}", path.display()))?;
    let api = unsafe {
        macro_rules! sym {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("qwen3-tts {}: {e}", $name))?
            };
        }
        Api {
            version: sym!("qt_version"),
            last_error: sym!("qt_last_error"),
            init_default: sym!("qt_init_default_params"),
            init: sym!("qt_init"),
            free: sym!("qt_free"),
            tts_default: sym!("qt_tts_default_params"),
            synthesize: sym!("qt_synthesize"),
            audio_free: sym!("qt_audio_free"),
            model_type: sym!("qt_model_type"),
            extract_voice_ref: sym!("qt_extract_voice_ref"),
            voice_ref_free: sym!("qt_voice_ref_free"),
        }
    };
    *loaded = Some((lib, api));
    Ok(api)
}

/// The talker behind the engine's one interface: Base on the audio.cpp server, CustomVoice and VoiceDesign in the
/// qwentts.cpp library.
enum Inner {
    Native(Native),
    Server(ServerSide),
}

/// A loaded native talker and codec on the GPU; freed on drop.
struct Native {
    api: Api,
    raw: *mut RawContext,
    /// The last reference's conditioning by the hash of its samples: a block's phrases and retries share it.
    voice: std::sync::Mutex<Option<([u8; 32], VoiceRef)>>,
}

impl Drop for Native {
    fn drop(&mut self) {
        if let Some((_, mut r)) = self.voice.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            unsafe { (self.api.voice_ref_free)(&mut r) };
        }
        unsafe { (self.api.free)(self.raw) };
    }
}

/// The Base talker carried by the audio.cpp server; dropping it frees its memory there.
struct ServerSide {
    server: Arc<Server>,
    build: Build,
    id: &'static str,
}

impl Drop for ServerSide {
    fn drop(&mut self) {
        crate::engines::acpp::defer_unload_one(self.server.clone(), self.id);
    }
}

/// A Qwen3-TTS talker. One synthesis at a time is the caller's to keep.
pub struct Engine {
    inner: Inner,
    stop: AtomicBool,
}

// qt_synthesize is thread safe and the handle is only freed on drop.
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

/// What one phrase is said with: a named speaker (CustomVoice talker) or a reference to clone (Base talker) — mono
/// 24 kHz audio, with its transcript for the in-context mode or without it for the timbre alone.
pub struct Say<'a> {
    pub text: &'a str,
    pub lang: &'a str,
    pub speaker: Option<&'a str>,
    pub reference: Option<(&'a [f32], Option<&'a str>)>,
    pub instruct: Option<&'a str>,
    pub seed: u64,
    pub temperature: f32,
    pub top_k: i32,
    pub top_p: f32,
    pub max_new_tokens: i32,
}

/// The ggml backend module of a device the library loads beside itself; the CPU one ships with the library.
#[cfg(windows)]
fn module(build: Build) -> Option<&'static str> {
    match build {
        Build::Cuda13 | Build::Cuda12 => Some("ggml-cuda.dll"),
        Build::Vulkan => Some("ggml-vulkan.dll"),
        Build::Cpu | Build::Metal => None,
    }
}
#[cfg(not(windows))]
fn module(build: Build) -> Option<&'static str> {
    match build {
        Build::Cuda13 | Build::Cuda12 => Some("libggml-cuda.so"),
        Build::Vulkan => Some("libggml-vulkan.so"),
        Build::Cpu | Build::Metal => None,
    }
}

/// The ggml device the library runs a build on; the studio exposes one card, so the CUDA device is the first.
pub fn device(build: Build) -> &'static str {
    match build {
        Build::Cuda13 | Build::Cuda12 => "CUDA0",
        Build::Vulkan => "Vulkan0",
        Build::Cpu => "CPU",
        Build::Metal => "MTL0",
    }
}

/// The component of a device's backend module: the CUDA one is the build of this computer's card.
pub fn module_component(build: Build) -> Option<&'static str> {
    match build {
        Build::Cuda13 | Build::Cuda12 => Some("qwen3-tts-cuda"),
        Build::Vulkan => Some("qwen3-tts-vulkan"),
        Build::Cpu | Build::Metal => None,
    }
}

/// The components the voicing device needs: the audio.cpp server of its build for the Base talker, the native engine
/// and the device's backend module for CustomVoice and VoiceDesign, and the CUDA runtime they share.
pub fn build_components(models_root: &Path) -> Result<Vec<&'static str>, String> {
    let build = build(models_root)?;
    Ok(std::iter::once(crate::engines::acpp::component(build))
        .chain(std::iter::once("qwen3-tts-engine"))
        .chain(module_component(build))
        .chain(crate::engines::acpp::runtime_component(build))
        .collect())
}

/// The build the voicing device of the settings runs Qwen on (`tts_backend`, see `acpp::build_for`).
pub fn build(models_root: &Path) -> Result<Build, String> {
    crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))
}

/// The library and the backend module of the voicing device are on disk.
fn library_installed(models_root: &Path) -> bool {
    let d = dir(models_root);
    d.join(LIBRARY).is_file() && build(models_root).is_ok_and(|b| module(b).is_none_or(|m| d.join(m).is_file()))
}

pub fn is_engine(id: &str) -> bool {
    id == ENGINE || id == ENGINE_STRESS
}

/// The engine, its codec and the VoiceDesign talker of the quantisation are on disk.
pub fn design_installed(models_root: &Path, quant: &str) -> bool {
    library_installed(models_root) && dir(models_root).join(CODEC).is_file() && design_talker(models_root, quant).is_file()
}

pub fn installed(models_root: &Path, quant: &str, clone: bool, stress: bool) -> bool {
    let d = dir(models_root);
    (clone || library_installed(models_root))
        && d.join(CODEC).is_file()
        && talker(models_root, quant, clone).is_some_and(|t| t.is_file())
        && (!stress || d.join(STRESS_LORA).is_file())
}

fn cstring(s: &str, what: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("qwen3-tts: {what} contains NUL"))
}

unsafe extern "C" fn chunk_trampoline(samples: *const f32, n: i32, user: *mut c_void) -> bool {
    if !samples.is_null() && n > 0 && !user.is_null() {
        let sink = &*(user as *const &(dyn Fn(&[f32]) + Sync));
        sink(std::slice::from_raw_parts(samples, n as usize));
    }
    true
}

unsafe extern "C" fn cancel_trampoline(user: *mut c_void) -> bool {
    !user.is_null() && (*(user as *const AtomicBool)).load(Ordering::Relaxed)
}

impl Engine {
    /// The talker of `quant`: Base when `clone` — on the audio.cpp server, with the Russian stress adapter when
    /// `stress` — else the native CustomVoice library.
    pub fn load(models_root: &Path, build: Build, quant: &str, clone: bool, stress: bool) -> Result<Engine, String> {
        if stress && !clone {
            return Err("qwen3-tts: the stress adapter is trained on the Base talker".into());
        }
        if clone {
            return Engine::open_server(models_root, build, quant, stress);
        }
        let talker = talker(models_root, quant, false).ok_or_else(|| format!("qwen3-tts: no quantisation {quant}"))?;
        Engine::open_native(models_root, build, &talker, false, "custom_voice")
    }

    /// The VoiceDesign talker: a voice made from the description in `Say::instruct`, no speaker, no reference.
    pub fn load_design(models_root: &Path, build: Build, quant: &str) -> Result<Engine, String> {
        Engine::open_native(models_root, build, &design_talker(models_root, quant), false, "voice_design")
    }

    /// The Base talker of `quant` on the audio.cpp server of the voicing device: `qwen3-tts` plain, `qwen3-tts-ru`
    /// with the stress adapter. The server loads the weights at the first phrase, as it does Higgs.
    fn open_server(models_root: &Path, build: Build, quant: &str, stress: bool) -> Result<Engine, String> {
        if talker(models_root, quant, true).is_none() {
            return Err(format!("qwen3-tts: no quantisation {quant}"));
        }
        let id = if stress { ENGINE_STRESS } else { ENGINE };
        let root = repo_root(models_root)?;
        let server = crate::engines::acpp::server(&root, models_root, build, id)?;
        let rate = server.speech_rate(id).map_err(|e| crate::engines::acpp::localize(&e))?;
        if rate != SAMPLE_RATE {
            return Err(format!("qwen3-tts: the server answers at {rate} Hz, not {SAMPLE_RATE}"));
        }
        Ok(Engine { inner: Inner::Server(ServerSide { server, build, id }), stop: AtomicBool::new(false) })
    }

    fn open_native(models_root: &Path, build: Build, talker: &Path, stress: bool, expected: &str) -> Result<Engine, String> {
        let d = dir(models_root);
        let lib = d.clone();
        // its ggml libraries sit beside it under names other engines' libraries could share: this folder comes first
        let path = std::env::var("PATH").unwrap_or_default();
        if !std::env::split_paths(&path).any(|p| p == lib) {
            let joined = std::env::join_paths(std::iter::once(lib.clone()).chain(std::env::split_paths(&path))).map_err(|e| e.to_string())?;
            std::env::set_var("PATH", joined);
        }
        let api = library(&lib)?;
        let (t, c) = (cstring(&talker.to_string_lossy(), "talker path")?, cstring(&d.join(CODEC).to_string_lossy(), "codec path")?);
        let lora = if stress { Some(cstring(&d.join(STRESS_LORA).to_string_lossy(), "adapter path")?) } else { None };
        let device = cstring(device(build), "device")?;
        let mut p: InitParams = unsafe { std::mem::zeroed() };
        unsafe { (api.init_default)(&mut p) };
        p.abi_version = ABI_VERSION;
        p.talker_path = t.as_ptr();
        p.codec_path = c.as_ptr();
        p.device = device.as_ptr();
        if let Some(lora) = &lora {
            p.lora_path = lora.as_ptr();
            p.lora_scale = STRESS_LORA_SCALE;
        }
        let raw = unsafe { (api.init)(&p) };
        if raw.is_null() {
            return Err(format!("qwen3-tts: {}", unsafe { last_error(&api) }));
        }
        let engine = Engine {
            inner: Inner::Native(Native { api, raw, voice: std::sync::Mutex::new(None) }),
            stop: AtomicBool::new(false),
        };
        let Inner::Native(native) = &engine.inner else { unreachable!("built above") };
        let kind = unsafe { CStr::from_ptr((native.api.model_type)(native.raw)) }.to_string_lossy().into_owned();
        if kind != expected {
            return Err(format!("qwen3-tts: {} is a {kind} checkpoint, not {expected}", talker.display()));
        }
        Ok(engine)
    }

    pub fn version(&self) -> String {
        match &self.inner {
            Inner::Native(native) => unsafe { CStr::from_ptr((native.api.version)()) }.to_string_lossy().into_owned(),
            Inner::Server(_) => "audio.cpp qwen3_tts".into(),
        }
    }

    /// Stops the running synthesis within a frame (~83 ms).
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Speaks one phrase; `on_chunk` (when given) gets the audio as it is decoded and the answer holds all of it.
    pub fn speak(&self, say: &Say, on_chunk: Option<&(dyn Fn(&[f32]) + Sync)>) -> Result<Vec<f32>, String> {
        match &self.inner {
            Inner::Native(native) => self.speak_native(native, say, on_chunk),
            Inner::Server(server) => self.speak_server(server, say, on_chunk),
        }
    }

    fn speak_native(&self, native: &Native, say: &Say, on_chunk: Option<&(dyn Fn(&[f32]) + Sync)>) -> Result<Vec<f32>, String> {
        if let Some(s) = say.speaker.filter(|s| !SPEAKERS.iter().any(|k| k.0 == *s)) {
            return Err(format!("qwen3-tts: no speaker {s}"));
        }
        let text = cstring(say.text, "text")?;
        let speaker = say.speaker.map(|s| cstring(s, "speaker")).transpose()?;
        let ref_text = say.reference.and_then(|(_, t)| t).filter(|t| !t.trim().is_empty()).map(|t| cstring(t, "reference text")).transpose()?;
        let lang = lang_name(say.lang).map(|l| cstring(l, "lang")).transpose()?;
        let instruct = say.instruct.filter(|i| !i.trim().is_empty()).map(|i| cstring(i, "instruct")).transpose()?;
        let mut p: TtsParams = unsafe { std::mem::zeroed() };
        unsafe { (native.api.tts_default)(&mut p) };
        p.abi_version = ABI_VERSION;
        p.text = text.as_ptr();
        p.speaker = speaker.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let mut voice = native.voice.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((audio, _)) = say.reference {
            let key: [u8; 32] = *blake3::hash(unsafe { std::slice::from_raw_parts(audio.as_ptr() as *const u8, std::mem::size_of_val(audio)) }).as_bytes();
            if voice.as_ref().is_none_or(|(k, _)| *k != key) {
                if let Some((_, mut old)) = voice.take() {
                    unsafe { (native.api.voice_ref_free)(&mut old) };
                }
                let mut r: VoiceRef = unsafe { std::mem::zeroed() };
                if unsafe { (native.api.extract_voice_ref)(native.raw, audio.as_ptr(), audio.len() as i32, &mut r) } != 0 {
                    return Err(format!("qwen3-tts: {}", unsafe { last_error(&native.api) }));
                }
                *voice = Some((key, r));
            }
            let r = &voice.as_ref().expect("set above").1;
            p.ref_spk_emb = r.ref_spk_emb;
            p.ref_spk_dim = r.ref_spk_dim;
            if let Some(t) = &ref_text {
                p.ref_codes = r.ref_codes;
                p.ref_t = r.ref_t;
                p.ref_text = t.as_ptr();
            }
        }
        p.lang = lang.as_ref().map_or(std::ptr::null(), |l| l.as_ptr());
        p.instruct = instruct.as_ref().map_or(std::ptr::null(), |i| i.as_ptr());
        p.seed = (say.seed & i64::MAX as u64) as i64;
        p.temperature = say.temperature;
        p.top_k = say.top_k;
        p.top_p = say.top_p;
        if say.max_new_tokens > 0 {
            p.max_new_tokens = say.max_new_tokens;
        }
        self.stop.store(false, Ordering::Relaxed);
        p.cancel = Some(cancel_trampoline);
        p.cancel_user_data = &self.stop as *const AtomicBool as *mut c_void;
        // the library streams to its callback and leaves `out` empty, so the whole take is gathered here
        let gathered = std::sync::Mutex::new(Vec::<f32>::new());
        let sink = |a: &[f32]| {
            gathered.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(a);
            if let Some(f) = on_chunk {
                f(a);
            }
        };
        let sink_ref: &(dyn Fn(&[f32]) + Sync) = &sink;
        p.on_chunk = Some(chunk_trampoline);
        p.on_chunk_user_data = &sink_ref as *const &(dyn Fn(&[f32]) + Sync) as *mut c_void;
        let mut out = Audio { samples: std::ptr::null_mut(), n_samples: 0, sample_rate: 0, channels: 0 };
        let status = unsafe { (native.api.synthesize)(native.raw, &p, &mut out) };
        unsafe { (native.api.audio_free)(&mut out) };
        self.stop.store(false, Ordering::Relaxed);
        match status {
            0 => Ok(gathered.into_inner().unwrap_or_else(|e| e.into_inner())),
            STATUS_CANCELLED => Err(crate::jobs::CANCELLED.to_string()),
            _ => Err(format!("qwen3-tts: {}", unsafe { last_error(&native.api) })),
        }
    }

    fn speak_server(&self, engine: &ServerSide, say: &Say, on_chunk: Option<&(dyn Fn(&[f32]) + Sync)>) -> Result<Vec<f32>, String> {
        if let Some(speaker) = say.speaker {
            return Err(format!("qwen3-tts: the audio.cpp Base talker clones a reference and has no speaker {speaker}"));
        }
        let Some((reference, reference_text)) = say.reference else {
            return Err("qwen3-tts: the audio.cpp Base talker needs a reference to clone".into());
        };
        if reference.is_empty() {
            return Err("qwen3-tts: the reference to clone is empty".into());
        }
        let reference_text = reference_text.filter(|t| !t.trim().is_empty());
        let req = SpeechRequest {
            model: engine.id.to_string(),
            input: say.text.to_string(),
            voice_ref: Some(ServerVoiceRef::Wav(crate::audio::wavio::encode_wav(reference, SAMPLE_RATE as i32, 1))),
            reference_text: reference_text.map(str::to_string),
            language: lang_name(say.lang).map(str::to_string),
            options: server_request_options(say, reference_text.is_none()),
            stall: SPEECH_STALL,
        };
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        self.stop.store(false, Ordering::SeqCst);
        let _speaking = crate::engines::acpp::one_at_a_time_or_cancel(crate::engines::acpp::backend_key(engine.build.backend()), &self.stop)?;
        let mut gathered = Vec::new();
        let spoken = engine.server.speech_stream(&req, &self.stop, &mut |delta| {
            gathered.extend_from_slice(delta);
            if let Some(f) = on_chunk {
                f(delta);
            }
            Flow::Continue
        });
        self.stop.store(false, Ordering::SeqCst);
        spoken.map(|_| gathered).map_err(|e| crate::engines::acpp::localize(&e))
    }
}

/// The Base talker's request options: the take's sampling and seed, its token ceiling and — only for a reference
/// without a transcript — the speaker-embedding mode. The seed is a u32 the server reads from a string, as the other
/// audio.cpp engines take it.
fn server_request_options(say: &Say, x_vector_only: bool) -> Map<String, Value> {
    let mut options = Map::new();
    options.insert("seed".into(), json!((say.seed as u32).to_string()));
    options.insert("temperature".into(), json!(say.temperature));
    options.insert("top_k".into(), json!(say.top_k));
    options.insert("top_p".into(), json!(say.top_p));
    if say.max_new_tokens > 0 {
        options.insert("max_tokens".into(), json!(say.max_new_tokens));
    }
    if let Some(instruct) = say.instruct.filter(|i| !i.trim().is_empty()) {
        options.insert("instruct".into(), json!(instruct));
    }
    if x_vector_only {
        options.insert("x_vector_only_mode".into(), json!(true));
    }
    options
}

/// The studio root the audio.cpp server lives under. `Engine::load` predates the server and receives only the models
/// root, so the explicit root wins; the usual `<root>/models` gives its parent (the embedded desktop service can run
/// with another working directory), and a custom models root falls back to the working directory as `main` resolves it.
fn repo_root(models_root: &Path) -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("SPEECH_STUDIO_ROOT").filter(|root| !root.is_empty()) {
        return Ok(PathBuf::from(root));
    }
    if models_root.file_name().is_some_and(|name| name == "models") {
        if let Some(root) = models_root.parent() {
            return Ok(root.to_path_buf());
        }
    }
    std::env::current_dir().map_err(|e| format!("qwen3-tts: the working directory: {e}"))
}

unsafe fn last_error(api: &Api) -> String {
    let p = (api.last_error)();
    if p.is_null() { "unknown error".into() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn languages_map_to_the_names_the_library_reads() {
        assert_eq!(lang_name("ru"), Some("russian"));
        assert_eq!(lang_name("auto"), None);
        assert!(LANGS.iter().all(|l| lang_name(l).is_some()));
    }

    /// The server take carries the studio's sampling as audio.cpp reads it, its seed as a string u32, and the
    /// speaker-embedding mode exactly when the reference has no transcript.
    #[test]
    fn the_server_request_carries_sampling_seed_and_the_reference_mode() {
        let say = Say { text: "текст", lang: "ru", speaker: None, reference: None, instruct: Some("спокойно"), seed: 42, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 300 };
        let options = server_request_options(&say, true);
        assert_eq!(options["seed"], json!("42"));
        assert_eq!(options["temperature"], json!(0.7f32));
        assert_eq!(options["top_k"], json!(50));
        assert_eq!(options["top_p"], json!(0.9f32));
        assert_eq!(options["max_tokens"], json!(300));
        assert_eq!(options["instruct"], json!("спокойно"));
        assert_eq!(options["x_vector_only_mode"], json!(true));

        let open = server_request_options(&Say { max_new_tokens: 0, instruct: None, ..say }, false);
        assert!(!open.contains_key("max_tokens"));
        assert!(!open.contains_key("instruct"));
        assert!(!open.contains_key("x_vector_only_mode"), "a transcript uses the in-context mode");
    }

    /// The Base talker no longer needs the native qwentts.cpp library on disk: the audio.cpp server reads its GGUF.
    /// CustomVoice still does, so it is not installed without the library.
    #[test]
    fn the_base_talker_is_installed_without_the_native_library_and_customvoice_is_not() {
        let root = tempfile::tempdir().unwrap();
        let qwen = dir(root.path());
        std::fs::create_dir_all(&qwen).unwrap();
        std::fs::File::create(qwen.join("qwen-talker-1.7b-base-Q4_K_M.gguf")).unwrap();
        std::fs::File::create(qwen.join("qwen-talker-1.7b-customvoice-Q4_K_M.gguf")).unwrap();
        std::fs::File::create(qwen.join(CODEC)).unwrap();

        assert!(installed(root.path(), "Q4_K_M", true, false));
        assert!(!installed(root.path(), "Q4_K_M", false, false));
    }

    /// The real library and weights: `QWEN_ROOT` is a models root holding `qwen3-tts/` (qwen.dll, the codec and the
    /// talker); the CUDA libraries are on PATH.
    #[test]
    #[ignore]
    fn speaks_russian_on_the_gpu_and_streams() {
        let root = PathBuf::from(std::env::var("QWEN_ROOT").expect("QWEN_ROOT"));
        let quant = std::env::var("QWEN_QUANT").unwrap_or_else(|_| "Q4_K_M".into());
        let e = Engine::load(&root, Build::Cuda13, &quant, false, false).unwrap();
        eprintln!("qwentts {}", e.version());
        let say = Say { text: "Сегодня в восемь вечера мы встретимся у старого моста.", lang: "ru", speaker: Some("ryan"), reference: None, instruct: None, seed: 42, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 0 };
        let chunks = std::sync::atomic::AtomicUsize::new(0);
        let first = std::sync::Mutex::new(None);
        let started = std::time::Instant::now();
        let wav = e
            .speak(&say, Some(&|_: &[f32]| {
                chunks.fetch_add(1, Ordering::Relaxed);
                first.lock().unwrap().get_or_insert(started.elapsed());
            }))
            .unwrap();
        let secs = wav.len() as f64 / SAMPLE_RATE as f64;
        eprintln!("[OK] {secs:.2} s of audio in {:.3} s, first sound {:?}, {} chunks", started.elapsed().as_secs_f64(), first.lock().unwrap(), chunks.load(Ordering::Relaxed));
        assert!(secs > 1.5 && secs < 10.0, "{secs}");
        if let Ok(out) = std::env::var("QWEN_OUT") {
            crate::audio::wavio::write_mono_f32(Path::new(&out), &wav, SAMPLE_RATE).unwrap();
        }
    }

    /// Our sampling against the model card's on one long phrase, six seeds each: length and pauses over 0.6 s inside.
    /// `QWEN_ROOT` as above.
    #[test]
    #[ignore]
    fn pauses_by_sampling() {
        let root = PathBuf::from(std::env::var("QWEN_ROOT").expect("QWEN_ROOT"));
        let e = Engine::load(&root, Build::Cuda13, "Q4_K_M", false, false).unwrap();
        let text = "Сегодня утром мы обсудили выпуск, договорились перенести его на пятницу, отдать субтитры Анне, а голоса оставить такими, какие они есть сейчас, потому что менять их перед самым выпуском слишком рискованно.";
        let pauses = |wav: &[f32]| -> Vec<f64> {
            let hop = SAMPLE_RATE as usize / 50;
            let rms: Vec<f64> = wav.chunks(hop).map(|c| (c.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / c.len() as f64).sqrt()).collect();
            let thr = (rms.iter().copied().fold(0.0, f64::max) * 0.01).max(10f64.powf(-70.0 / 20.0));
            let loud: Vec<bool> = rms.iter().map(|&r| r > thr).collect();
            let (Some(a), Some(z)) = (loud.iter().position(|&l| l), loud.iter().rposition(|&l| l)) else { return Vec::new() };
            let mut out = Vec::new();
            let mut run = 0usize;
            for &l in &loud[a..=z] {
                if l {
                    if run > 30 {
                        out.push(run as f64 * 0.02);
                    }
                    run = 0;
                } else {
                    run += 1;
                }
            }
            out
        };
        for (name, temperature, top_k, top_p) in [("ours", 0.7, 50, 0.9), ("card", 0.9, 50, 1.0)] {
            let mut lens = Vec::new();
            let mut counts = Vec::new();
            for seed in 1..=6u64 {
                let say = Say { text, lang: "ru", speaker: Some("ryan"), reference: None, instruct: None, seed, temperature, top_k, top_p, max_new_tokens: 0 };
                let wav = e.speak(&say, None).unwrap();
                let secs = wav.len() as f64 / SAMPLE_RATE as f64;
                let p = pauses(&wav);
                eprintln!("{name} seed {seed}: {secs:.1} s, pauses over 0.6 s: {p:.2?}");
                lens.push(secs);
                counts.push(p.len());
            }
            eprintln!("[OK] {name}: mean {:.1} s, pauses over 0.6 s per take {:.1}", lens.iter().sum::<f64>() / 6.0, counts.iter().sum::<usize>() as f64 / 6.0);
        }
    }

    /// Cloning on the Base talker, after the CustomVoice one was loaded and freed in the same process: `QWEN_REF` is a
    /// mono 24 kHz WAV, `QWEN_REF_TEXT` its transcript.
    #[test]
    #[ignore]
    fn clones_a_reference_after_the_named_voices_were_freed() {
        let root = PathBuf::from(std::env::var("QWEN_ROOT").expect("QWEN_ROOT"));
        drop(Engine::load(&root, Build::Cuda13, "Q4_K_M", false, false).unwrap());
        let e = Engine::load(&root, Build::Cuda13, "Q4_K_M", true, false).unwrap();
        let (reference, sr) = crate::audio::wavio::read_mono_f32(Path::new(&std::env::var("QWEN_REF").expect("QWEN_REF"))).unwrap();
        assert_eq!(sr, SAMPLE_RATE);
        let text = std::env::var("QWEN_REF_TEXT").ok();
        let say = Say { text: "Только после завтрака.", lang: "ru", speaker: None, reference: Some((&reference, text.as_deref())), instruct: None, seed: 7, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 0 };
        let wav = e.speak(&say, None).unwrap();
        eprintln!("[OK] clone {:.2} s", wav.len() as f64 / SAMPLE_RATE as f64);
        if let Ok(out) = std::env::var("QWEN_OUT") {
            crate::audio::wavio::write_mono_f32(Path::new(&out), &wav, SAMPLE_RATE).unwrap();
        }
    }

    /// The same marked phrases from the Base talker without and with the stress adapter, same reference and seed:
    /// `QWEN_REF`, `QWEN_REF_TEXT` as above, `QWEN_OUT_DIR` gets `<n>-base.wav` and `<n>-stress.wav`.
    #[test]
    #[ignore]
    fn the_stress_adapter_loads_beside_the_quantised_base_and_speaks() {
        let root = PathBuf::from(std::env::var("QWEN_ROOT").expect("QWEN_ROOT"));
        let out = PathBuf::from(std::env::var("QWEN_OUT_DIR").expect("QWEN_OUT_DIR"));
        let (reference, sr) = crate::audio::wavio::read_mono_f32(Path::new(&std::env::var("QWEN_REF").expect("QWEN_REF"))).unwrap();
        assert_eq!(sr, SAMPLE_RATE);
        let ref_text = std::env::var("QWEN_REF_TEXT").ok();
        let phrases = [
            "Он запер ста\u{301}рый замо\u{301}к и пошёл к за\u{301}мку на горе\u{301}.",
            "Мука\u{301} была\u{301} в мешке\u{301}, а му\u{301}ка — в душе\u{301}.",
            "В а\u{301}тласе на столе\u{301} лежа\u{301}л кусо\u{301}к атла\u{301}са.",
        ];
        assert!(Engine::load(&root, Build::Cuda13, "Q4_K_M", false, true).is_err(), "the adapter is for the Base talker");
        for stress in [false, true] {
            let e = Engine::load(&root, Build::Cuda13, "Q4_K_M", true, stress).unwrap();
            for (n, text) in phrases.iter().enumerate() {
                let say = Say { text, lang: "ru", speaker: None, reference: Some((&reference, ref_text.as_deref())), instruct: None, seed: 11, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 0 };
                let started = std::time::Instant::now();
                let wav = e.speak(&say, None).unwrap();
                let secs = wav.len() as f64 / SAMPLE_RATE as f64;
                eprintln!("[OK] {} {n}: {secs:.2} s in {:.2} s", if stress { "stress" } else { "base" }, started.elapsed().as_secs_f64());
                assert!(secs > 1.0 && secs < 15.0, "{secs}");
                crate::audio::wavio::write_mono_f32(&out.join(format!("{n}-{}.wav", if stress { "stress" } else { "base" })), &wav, SAMPLE_RATE).unwrap();
            }
        }
    }
}
