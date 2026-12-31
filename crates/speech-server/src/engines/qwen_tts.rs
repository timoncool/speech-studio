//! Qwen3-TTS: the Base talker (voice cloning, with or without the Russian stress adapter) on the audio.cpp server,
//! whose qwen3_tts backend reads the qwentts.cpp GGUF in place on the `cuda_perf` preset with a voice-prompt cache;
//! CustomVoice and VoiceDesign stay on qwentts.cpp's own C ABI (`qwen.h`, struct ABI 7), which the audio.cpp backend
//! does not read.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use acpp_server::asset::Build;
use acpp_server::{Flow, ModelEntry, Server, SpeechRequest, VoiceRef as ServerVoiceRef};
use libloading::Library;
use serde_json::{json, Map, Value};

use crate::engines::{acpp, tts_host};
use crate::engines::{hw, models};
use crate::components::capabilities::targets::{visible_cards, target_device, VisibleCard};

#[cfg(test)]
#[path = "qwen_tts/device_tests.rs"]
pub(super) mod device_tests;
#[path = "qwen_tts/native_generation.rs"]
mod native_generation;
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
struct LoadedLibrary {
    _library: Library,
    api: Result<Api, String>,
    resident: native_generation::Resident,
}

static LOADED: Mutex<Option<LoadedLibrary>> = Mutex::new(None);

fn library(selection: native_generation::Selection) -> Result<Api, String> {
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    let resident = selection.inspect()?;
    if let Some(prior) = loaded.as_mut() {
        resident.check(&prior.resident)?;
        selection.confirm()?;
        prior.resident.remember(resident);
        return prior.api.clone();
    }
    let path = std::path::absolute(&selection.path).map_err(|e| e.to_string())?;
    selection.confirm()?;
    // Search beside this particular library, never prepend a generation to
    // the process PATH where other jobs and child processes could inherit it.
    #[cfg(windows)]
    let open = || unsafe {
        use libloading::os::windows::{Library as WinLibrary, LOAD_WITH_ALTERED_SEARCH_PATH};
        WinLibrary::load_with_flags(&path, LOAD_WITH_ALTERED_SEARCH_PATH).map(Library::from)
    };
    #[cfg(not(windows))]
    let open = || unsafe { Library::new(&path) };
    let lib = super::library_retry::native(&path, open, std::thread::sleep)?;
    let api = (|| unsafe {
        macro_rules! sym {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("qwen3-tts {}: {e}", $name))?
            };
        }
        Ok::<Api, String>(Api {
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
        })
    })();
    // Even an incomplete ABI can have installed ggml's global terminate handler.
    *loaded = Some(LoadedLibrary { _library: lib, api: api.clone(), resident });
    api
}

/// The talker behind the engine's one interface: Base on the audio.cpp server, CustomVoice and VoiceDesign in the
/// qwentts.cpp library.
enum Inner {
    Native(Native),
    Server(ServerSide),
}

/// A loaded native talker and codec on the GPU; freed on drop.
struct Native {
    device: NativeDevice,
    _weights: Option<Arc<crate::app::component_sessions::Lease>>,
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

trait BaseServer {
    fn models(&self) -> &[ModelEntry];
    fn rate(&self, id: &str) -> Result<u32, String>;
    fn speech_session(self: &Arc<Self>, id: &'static str) -> Result<(), String>;
    fn defer_unload(self: Arc<Self>, id: &'static str);
}

impl BaseServer for Server {
    fn models(&self) -> &[ModelEntry] {
        &self.config().models
    }

    fn rate(&self, id: &str) -> Result<u32, String> {
        self.speech_rate(id).map_err(|e| acpp::localize(&e))
    }

    fn speech_session(self: &Arc<Self>, id: &'static str) -> Result<(), String> {
        acpp::speech_session(self, id)
    }

    fn defer_unload(self: Arc<Self>, id: &'static str) {
        acpp::defer_unload_one(self, id);
    }
}

struct Catalogue {
    root: PathBuf,
    quant: String,
    adapter: Option<PathBuf>,
}

thread_local! {
    // audio.cpp builds the catalogue synchronously. A generation has no active.json.
    static CATALOGUE: std::cell::RefCell<Option<Catalogue>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn catalogue_quant(root: &Path) -> Option<String> {
    CATALOGUE.with_borrow(|slot| slot.as_ref().filter(|c| c.root == root).map(|c| c.quant.clone()))
}

pub(super) fn catalogue_adapter(root: &Path) -> Option<PathBuf> {
    CATALOGUE.with_borrow(|slot| slot.as_ref().filter(|c| c.root == root).and_then(|c| c.adapter.clone()))
}

type Weights = (PathBuf, Arc<crate::app::component_sessions::Lease>);

fn base_generation(root: &Path, unit: &str, member: &str) -> Result<Option<Weights>, String> {
    // UI/preview can have a prepared binding but no queue controller.
    let snapshot = match crate::jobs::current_components() {
        Some(snapshot) => snapshot,
        None => {
            let data = super::PREPARED.with_borrow(|slot| slot.as_ref()
                .filter(|binding| binding.models == root).map(|binding| binding.data.clone()));
            let data = match data {
                Some(data) => data,
                None if root.file_name().is_some_and(|name| name == "models") => repo_root(root)?,
                None => return Ok(None),
            };
            acpp::audio_snapshot(&data)?
        }
    };
    models::pinned_tts_generation(&snapshot, unit, member)
}

pub(super) fn stress_generation(models_root: &Path) -> Result<Option<Weights>, String> {
    let member = format!("{DIR}/{STRESS_LORA}");
    let Some((root, lease)) = base_generation(models_root, STRESS_UNIT, &member)? else { return Ok(None) };
    let path = lease.lookup(&format!("models/{member}")).map_err(|e| format!("{STRESS_UNIT}: {e:#}"))?;
    if !lease.includes(STRESS_UNIT) || path != root.join(member) {
        return Err("generation_changed".into());
    }
    Ok(Some((path, lease)))
}

/// Both quantisations share the same model id. Only the server process may change between phrases.
struct ServerSide<S: BaseServer = Server> {
    root: PathBuf,
    models_root: PathBuf,
    generation: Option<Weights>,
    adapter: Option<Weights>,
    build: Build,
    id: &'static str,
    quant: String,
    last: Mutex<Option<Arc<S>>>,
}

impl ServerSide<Server> {
    fn connect(&self, weights: &Path, held: &MutexGuard<'_, ()>) -> Result<Arc<Server>, String> {
        if self.generation.is_some() || self.adapter.is_some() {
            // The prepared binding names the selection root, not the leased catalogue.
            let data = acpp::server_root(&self.root, &self.models_root, self.build, self.id)?;
            let snapshot = acpp::audio_snapshot(&data)?;
            let check = |unit, expected: &Option<Weights>| -> Result<(), String> {
                let current = acpp::selected(&snapshot, unit)?;
                if current.as_ref().map(|l| l.generation()) != expected.as_ref().map(|(_, l)| l.generation()) {
                    return Err("generation_changed".into());
                }
                Ok(())
            };
            check(if self.quant == "Q8_0" { "qwen3-tts-q8_0" } else { ENGINE }, &self.generation)?;
            if self.id == ENGINE_STRESS { check(STRESS_UNIT, &self.adapter)?; }
            acpp::open_pinned(&data, weights, self.build, self.id, held, &snapshot)
        } else {
            acpp::server_under_gate(&self.root, weights, self.build, self.id, held)
        }
    }
}

impl<S: BaseServer> ServerSide<S> {
    fn new(models_root: &Path, build: Build, quant: &str, stress: bool) -> Result<Self, String> {
        let base = talker(models_root, quant, true)
            .ok_or_else(|| format!("qwen3-tts: no quantisation {quant}"))?;
        let generation = talker_generation(quant, &base, "base")?;
        let adapter = if stress { stress_generation(models_root)? } else { None };
        Ok(Self {
            generation,
            adapter,
            root: repo_root(models_root)?,
            models_root: models_root.to_path_buf(),
            build,
            id: if stress { ENGINE_STRESS } else { ENGINE },
            quant: quant.to_string(),
            last: Mutex::new(None),
        })
    }

    fn check_quant(&self) -> Result<(), String> {
        let selected = crate::engines::models::qwen_quant(&self.models_root);
        if selected != self.quant {
            return Err(format!("{}: quantisation changed from {} to {selected}; reload the voice and retry", self.id, self.quant));
        }
        Ok(())
    }

    fn resolve(
        &self, held: &MutexGuard<'_, ()>, stop: &AtomicBool,
        get: impl FnOnce(&Self, &Path, &MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
    ) -> Result<Arc<S>, String> {
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        self.check_quant()?;
        let weights = self.generation.as_ref().map_or(&self.models_root, |(root, _)| root);
        let adapter = (self.id == ENGINE_STRESS).then(|| self.adapter.as_ref()
            .map_or_else(|| dir(&self.models_root).join(STRESS_LORA), |(path, _)| path.clone()));
        let server = if self.generation.is_some() || self.adapter.is_some() {
            struct Restore(Option<Catalogue>);
            impl Drop for Restore {
                fn drop(&mut self) { CATALOGUE.replace(self.0.take()); }
            }
            let _restore = Restore(CATALOGUE.replace(Some(Catalogue {
                root: weights.clone(), quant: self.quant.clone(), adapter: adapter.clone(),
            })));
            get(self, weights, held)?
        } else {
            get(self, weights, held)?
        };
        // Settings can change and change back while the server builds its catalogue.
        let expected = base_model(weights, &self.quant, adapter.as_deref())
            .ok_or_else(|| format!("{}: missing model files for {}", self.id, self.quant))?;
        let actual = server.models().iter().find(|m| m.id == self.id)
            .ok_or_else(|| format!("{}: missing from the server catalogue", self.id))?;
        if actual.path != expected.path || actual.family != expected.family || actual.task != expected.task
            || actual.mode != expected.mode || actual.load_options != expected.load_options
            || actual.session_options != expected.session_options || actual.default_request_options != expected.default_request_options
        {
            return Err(format!("{}: server configuration does not match {} (expected {}, got {}); reload the voice and retry",
                self.id, self.quant, expected.path.display(), actual.path.display()));
        }
        let rate = server.rate(self.id)?;
        for (_, lease) in self.generation.iter().chain(&self.adapter) {
            lease.confirm(lease.generation(), false).map_err(|e| format!("qwen3-tts: {e:#}"))?;
        }
        if rate != SAMPLE_RATE {
            return Err(format!("qwen3-tts: the server answers at {rate} Hz, not {SAMPLE_RATE}"));
        }
        self.check_quant()?;
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        Ok(server)
    }

    fn validate_load(
        &self, stop: &AtomicBool,
        get: impl FnOnce(&Self, &Path, &MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
    ) -> Result<(), String> {
        let held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.build.backend()), stop)?;
        self.resolve(&held, stop, get).map(drop)
    }

    fn request<T>(
        &self, stop: &AtomicBool,
        get: impl FnOnce(&Self, &Path, &MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
        stream: impl FnOnce(&S, Duration) -> Result<T, String>,
    ) -> Result<T, String> {
        let held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.build.backend()), stop)?;
        tts_host::admitted()?;
        let server = self.resolve(&held, stop, get)?;
        server.speech_session(self.id)?;
        self.check_quant()?;
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        let stall = tts_host::remaining(SPEECH_STALL)?;
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = Some(server.clone());
        stream(&server, stall)
    }
}

impl<S: BaseServer> Drop for ServerSide<S> {
    fn drop(&mut self) {
        if let Some(server) = self.last.get_mut().unwrap_or_else(|p| p.into_inner()).take() {
            server.defer_unload(self.id);
        }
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

/// Standard unaddressed builds use the first process-visible device.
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
    build(models_root).and_then(|b| native_generation::resolve(models_root, b)).is_ok()
}

pub fn is_engine(id: &str) -> bool {
    id == ENGINE || id == ENGINE_STRESS
}

/// The engine, its codec and the VoiceDesign talker of the quantisation are on disk.
pub fn design_installed(models_root: &Path, quant: &str) -> bool {
    library_installed(models_root)
        && native_weights_installed(quant, &design_talker(models_root, quant), "voice_design")
}

pub fn installed(models_root: &Path, quant: &str, clone: bool, stress: bool) -> bool {
    if !clone {
        return !stress && library_installed(models_root) && talker(models_root, quant, false)
            .is_some_and(|path| native_weights_installed(quant, &path, "custom_voice"));
    }
    let Some(base) = talker(models_root, quant, true) else { return false };
    native_weights_installed(quant, &base, "base")
        && (!stress || match stress_generation(models_root) {
            Ok(Some((path, _))) => path.is_file(),
            Ok(None) => dir(models_root).join(STRESS_LORA).is_file(),
            Err(_) => false,
        })
}

fn native_weights_installed(quant: &str, path: &Path, role: &str) -> bool {
    match talker_generation(quant, path, role) {
        Ok(Some((root, _))) => path.file_name().is_some_and(|name| dir(&root).join(name).is_file()),
        Ok(None) => path.is_file() && path.with_file_name(CODEC).is_file(),
        Err(_) => false,
    }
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

#[derive(Clone, Debug, PartialEq)]
pub(super) struct NativeDevice {
    pub(super) build: Build,
    pub(super) target: Option<String>,
    pub(super) ordinal: u32,
    compute: Option<(u32, u32)>,
}

impl NativeDevice {
    #[cfg(test)]
    pub(super) fn fixture_cuda() -> Self {
        Self { build: Build::Cuda13, target: Some("cuda-a".into()), ordinal: 0, compute: Some((8, 6)) }
    }

    fn select<'a>(build: Build, requested: Option<&str>, cards: &'a [VisibleCard]) -> Result<&'a VisibleCard, String> {
        let backend = if build == Build::Vulkan { "vulkan" } else { "gpu" };
        let mut matches = cards.iter().filter(|card| card.backend == backend &&
            requested.map_or(card.slot == 0, |id| id == card.id));
        let card = matches.next().ok_or("unavailable")?;
        if matches.next().is_some() || !card.supported || (build == Build::Vulkan && card.slot != 0) {
            return Err("unavailable".into());
        }
        Ok(card)
    }

    pub(super) fn capture(root: &Path, build: Build) -> Result<Self, String> {
        let requested = acpp::voice_stage_target(root)?;
        if matches!(build, Build::Cpu | Build::Metal) {
            if requested.is_some() { return Err("unavailable".into()); }
            return Ok(Self { build, target: None, ordinal: 0, compute: None });
        }
        if models::LAUNCH.get().is_some_and(|launch| !launch.unchanged()) {
            return Err("restart_required".into());
        }
        let inventory = hw::refresh_local_inventory();
        let cards = visible_cards(&inventory);
        let card = Self::select(build, requested.as_deref(), &cards)?;
        let key = target_device(&inventory, &card.id).map_err(|_| "unavailable")?;
        let compute = match inventory.resolve(&key).map_err(|_| "unavailable")? {
            hw::LocalDevice::Cuda(gpu) => {
                let hw::Availability::Available(cuda) = &inventory.cuda else { return Err("unavailable".into()) };
                let compute = gpu.compute.ok_or("unavailable")?;
                if !cuda.complete || gpu.ordinal != card.slot ||
                    speech_setup::build::build_for_card(compute, cuda.cuda_driver.ok_or("unavailable")?) != Some(build) {
                    return Err("unavailable".into());
                }
                Some(compute)
            }
            hw::LocalDevice::Vulkan(gpu) if gpu.visible_index == 0 => None,
            _ => return Err("unavailable".into()),
        };
        Ok(Self { build, target: Some(card.id.clone()), ordinal: card.slot, compute })
    }

    pub(super) fn name(&self) -> String {
        match self.build {
            Build::Cuda12 | Build::Cuda13 => format!("CUDA{}", self.ordinal),
            _ => device(self.build).to_owned(),
        }
    }

    pub(super) fn modules(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(LIBRARY).chain(module(self.build))
    }
}

fn init_native<T>(
    selected: &NativeDevice, talker: &CStr, codec: &CStr, lora: Option<&CStr>,
    defaults: impl FnOnce(&mut InitParams), report: impl FnOnce() -> speech_sys::hw::GpuReport,
    init: impl FnOnce(&InitParams) -> T,
) -> Result<T, String> {
    let build = selected.build;
    let device = cstring(&selected.name(), "device")?;
    let mut p: InitParams = unsafe { std::mem::zeroed() };
    defaults(&mut p);
    if p.abi_version != ABI_VERSION {
        return Err(format!("qwen3-tts: unverified_route: ABI {}", p.abi_version));
    }
    p.talker_path = talker.as_ptr();
    p.codec_path = codec.as_ptr();
    p.device = device.as_ptr();
    if let Some(lora) = lora {
        p.lora_path = lora.as_ptr();
        p.lora_scale = STRESS_LORA_SCALE;
    }
    let compute = match (build, selected.compute) {
        (_, Some(compute)) => Some(compute),
        (Build::Cuda12 | Build::Cuda13, None) if selected.target.is_none() => report().compute.and_then(|cc| {
            let (major, minor) = cc.split_once('.')?;
            if !major.bytes().chain(minor.bytes()).all(|b| b.is_ascii_digit()) {
                return None;
            }
            let major = major.parse::<u32>().ok()?;
            let minor = minor.parse::<u32>().ok()?;
            (major > 0).then_some((major, minor))
        }),
        _ => None,
    };
    // qwentts.cpp 0.2.1/0.2.2 defaults to false; this guards predictor intermediates, not PCM.
    let required = build == Build::Vulkan || compute.is_some_and(|cc| cc < (8, 0));
    if required {
        p.clamp_fp16 = true;
    }
    tracing::info!(?build, ?compute, required, clamp_fp16 = p.clamp_fp16, "qwen3-tts native init");
    Ok(init(&p))
}

#[derive(Clone, Copy)]
enum Talker {
    Base,
    CustomVoice,
    VoiceDesign,
}

pub(super) fn talker_generation(quant: &str, path: &Path, role: &str)
    -> Result<Option<(PathBuf, Arc<crate::app::component_sessions::Lease>)>, String>
{
    let suffix = match quant {
        "Q4_K_M" => "",
        "Q8_0" => "-q8_0",
        _ => return Err(format!("qwen3-tts: no quantisation {quant}")),
    };
    let prefix = match role {
        "base" => ENGINE,
        "custom_voice" => "qwen3-tts-customvoice",
        "voice_design" => "qwen3-tts-design",
        _ => return Err(format!("qwen3-tts: unknown role {role}")),
    };
    let name = path.file_name().and_then(|s| s.to_str()).ok_or("invalid Qwen talker path")?;
    let unit = format!("{prefix}{suffix}");
    let member = format!("{DIR}/{name}");
    let generation = if role == "base" {
        let root = path.parent().and_then(Path::parent).ok_or("invalid Qwen talker path")?;
        base_generation(root, &unit, &member)?
    } else {
        super::models::tts_generation(&unit, &member)?
    };
    if let Some((_, lease)) = &generation {
        let codec = lease.lookup(&format!("models/{DIR}/{CODEC}")).map_err(|e| format!("qwen3-tts codec: {e:#}"))?;
        verify_codec(&codec)?;
    }
    Ok(generation)
}

pub(crate) fn verify_codec(codec: &Path) -> Result<(), String> {
    let digest = speech_setup::sha256_file(codec, &|| false).map_err(|e| format!("qwen3-tts codec: {e}"))?;
    if digest.as_deref() != Some("1883beeed99348fc35e23dd225e9082f93f6f8c109330a33d935baa8acdbfd94") {
        return Err("qwen3-tts: incompatible 12 Hz codec".into());
    }
    Ok(())
}

impl Engine {
    pub(super) fn native_device(&self) -> Option<&NativeDevice> {
        match &self.inner {
            Inner::Native(native) => Some(&native.device),
            Inner::Server(_) => None,
        }
    }

    /// The talker of `quant`: Base when `clone` — on the audio.cpp server, with the Russian stress adapter when
    /// `stress` — else the native CustomVoice library.
    pub fn load(models_root: &Path, build: Build, quant: &str, clone: bool, stress: bool) -> Result<Engine, String> {
        let kind = if clone { Talker::Base } else { Talker::CustomVoice };
        Self::load_with(models_root, build, quant, kind, stress, Self::open_server, Self::open_native)
    }

    fn load_with<T>(
        models_root: &Path, build: Build, quant: &str, kind: Talker, stress: bool,
        server: impl FnOnce(&Path, Build, &str, bool) -> Result<T, String>,
        native: impl FnOnce(&Path, Build, &Path, bool, &str) -> Result<T, String>,
    ) -> Result<T, String> {
        match kind {
            Talker::Base => server(models_root, build, quant, stress),
            _ if stress => Err("qwen3-tts: the stress adapter is trained on the Base talker".into()),
            Talker::CustomVoice => {
                let talker = talker(models_root, quant, false).ok_or_else(|| format!("qwen3-tts: no quantisation {quant}"))?;
                native(models_root, build, &talker, false, "custom_voice")
            }
            Talker::VoiceDesign => native(models_root, build, &design_talker(models_root, quant), false, "voice_design"),
        }
    }

    /// The VoiceDesign talker: a voice made from the description in `Say::instruct`, no speaker, no reference.
    pub fn load_design(models_root: &Path, build: Build, quant: &str) -> Result<Engine, String> {
        Self::load_with(models_root, build, quant, Talker::VoiceDesign, false, Self::open_server, Self::open_native)
    }

    /// The Base talker of `quant` on the audio.cpp server of the voicing device: `qwen3-tts` plain, `qwen3-tts-ru`
    /// with the stress adapter. The server loads the weights at the first phrase, as it does Higgs.
    fn open_server(models_root: &Path, build: Build, quant: &str, stress: bool) -> Result<Engine, String> {
        let engine = ServerSide::<Server>::new(models_root, build, quant, stress)?;
        let stop = AtomicBool::new(false);
        engine.validate_load(&stop, |client, weights, held| {
            let server = client.connect(weights, held)?;
            *client.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(server.clone());
            Ok(server)
        })?;
        // audio.cpp b257ecbf exposes no clamp control; its internal precision is not reported.
        tracing::info!(?build, stress, "qwen3-tts audio.cpp Base: clamp_fp16 not client-controlled");
        Ok(Engine { inner: Inner::Server(engine), stop })
    }

    fn open_native(models_root: &Path, build: Build, talker: &Path, stress: bool, expected: &str) -> Result<Engine, String> {
        let device = NativeDevice::capture(models_root, build)?;
        let quant = QUANTS.iter().find(|(q, custom, _)| {
            (expected == "custom_voice" && talker.ends_with(custom))
                || (expected == "voice_design" && talker == design_talker(models_root, q))
        }).ok_or("qwen3-tts: unsupported native checkpoint")?.0;
        let generation = talker_generation(quant, talker, expected)?;
        let d = dir(generation.as_ref().map_or(models_root, |(root, _)| root.as_path()));
        let talker = d.join(talker.file_name().ok_or("invalid Qwen talker path")?);
        let selection = native_generation::resolve(models_root, build)?;
        let (t, c) = (cstring(&talker.to_string_lossy(), "talker path")?, cstring(&d.join(CODEC).to_string_lossy(), "codec path")?);
        let lora = if stress { Some(cstring(&d.join(STRESS_LORA).to_string_lossy(), "adapter path")?) } else { None };
        let api = library(selection)?;
        if NativeDevice::capture(models_root, build)? != device { return Err("device_changed".into()); }
        let raw = init_native(
            &device, &t, &c, lora.as_deref(),
            |p| unsafe { (api.init_default)(p) }, speech_sys::hw::gpu_report,
            |p| unsafe { (api.init)(p) },
        )?;
        if raw.is_null() {
            return Err(format!("qwen3-tts: {}", unsafe { last_error(&api) }));
        }
        let engine = Engine {
            inner: Inner::Native(Native {
                device,
                _weights: generation.map(|(_, lease)| lease), api, raw, voice: Mutex::new(None),
            }),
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
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            gathered.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(a);
            if let Some(f) = on_chunk {
                f(a);
            }
        };
        let sink_ref: &(dyn Fn(&[f32]) + Sync) = &sink;
        p.on_chunk = Some(chunk_trampoline);
        p.on_chunk_user_data = &sink_ref as *const &(dyn Fn(&[f32]) + Sync) as *mut c_void;
        let mut out = Audio { samples: std::ptr::null_mut(), n_samples: 0, sample_rate: 0, channels: 0 };
        tts_host::remaining(SPEECH_STALL)?;
        let status = unsafe { (native.api.synthesize)(native.raw, &p, &mut out) };
        unsafe { (native.api.audio_free)(&mut out) };
        if self.stop.swap(false, Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        tts_host::remaining(SPEECH_STALL)?;
        match status {
            0 => Ok(gathered.into_inner().unwrap_or_else(|e| e.into_inner())),
            STATUS_CANCELLED => Err(crate::jobs::CANCELLED.to_string()),
            _ => Err(format!("qwen3-tts: {}", unsafe { last_error(&native.api) })),
        }
    }

    fn server_request(id: &str, say: &Say) -> Result<SpeechRequest, String> {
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
        Ok(SpeechRequest {
            model: id.to_string(),
            input: say.text.to_string(),
            voice_ref: Some(ServerVoiceRef::Wav(crate::audio::wavio::encode_wav(reference, SAMPLE_RATE as i32, 1))),
            reference_text: reference_text.map(str::to_string),
            language: lang_name(say.lang).map(str::to_string),
            options: server_request_options(say, reference_text.is_none()),
            stall: SPEECH_STALL,
        })
    }

    fn speak_server(&self, engine: &ServerSide, say: &Say, on_chunk: Option<&(dyn Fn(&[f32]) + Sync)>) -> Result<Vec<f32>, String> {
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        self.stop.store(false, Ordering::SeqCst);
        let req = Self::server_request(engine.id, say)?;
        let spoken = engine.request(&self.stop, ServerSide::connect, |server, stall| {
            Self::stream_base(req, stall, &self.stop, on_chunk, |request, emit| {
                server.speech_stream(request, &self.stop, emit).map(|_| ()).map_err(|e| acpp::localize(&e))
            })
        });
        self.stop.store(false, Ordering::SeqCst);
        spoken
    }

    fn stream_base(
        mut req: SpeechRequest, stall: Duration, stop: &AtomicBool, on_chunk: Option<&(dyn Fn(&[f32]) + Sync)>,
        stream: impl FnOnce(&SpeechRequest, &mut dyn FnMut(&[f32]) -> Flow) -> Result<(), String>,
    ) -> Result<Vec<f32>, String> {
        let mut gathered = Vec::new();
        req.stall = stall;
        let result = stream(&req, &mut |delta| {
            if stop.load(Ordering::SeqCst) || tts_host::remaining(SPEECH_STALL).is_err() {
                return Flow::Stop;
            }
            if !delta.is_empty() {
                gathered.extend_from_slice(delta);
                if let Some(f) = on_chunk {
                    f(delta);
                }
            }
            Flow::Continue
        });
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        tts_host::remaining(SPEECH_STALL)?;
        result?;
        if gathered.is_empty() && tts_host::single_shot() {
            return Err("Qwen3-TTS: empty speech response".into());
        }
        Ok(gathered)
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
pub(super) mod tests {
    use super::*;
    use std::path::PathBuf;

    struct FakeServer {
        model: ModelEntry,
        sessions: Mutex<Vec<&'static str>>,
        unloaded: Mutex<Vec<&'static str>>,
    }

    impl FakeServer {
        fn new(root: &Path, quant: &str, stress: bool) -> Arc<Self> {
            Arc::new(Self {
                model: server_model(root, quant, stress).unwrap(),
                sessions: Mutex::new(Vec::new()),
                unloaded: Mutex::new(Vec::new()),
            })
        }
    }

    impl BaseServer for FakeServer {
        fn models(&self) -> &[ModelEntry] {
            std::slice::from_ref(&self.model)
        }

        fn rate(&self, id: &str) -> Result<u32, String> {
            assert_eq!(id, self.model.id);
            Ok(self.model.output_rate.unwrap())
        }

        fn speech_session(self: &Arc<Self>, id: &'static str) -> Result<(), String> {
            assert_eq!(id, self.model.id);
            self.sessions.lock().unwrap().push(id);
            Ok(())
        }

        fn defer_unload(self: Arc<Self>, id: &'static str) {
            self.unloaded.lock().unwrap().push(id);
        }
    }

    fn base_files() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let folder = dir(root.path());
        std::fs::create_dir_all(&folder).unwrap();
        for file in [QUANTS[0].2, QUANTS[1].2, CODEC, STRESS_LORA] {
            std::fs::File::create(folder.join(file)).unwrap();
        }
        root
    }

    pub(crate) fn controlled_base(
        stop: &AtomicBool, start: impl FnOnce() -> Result<(), String>,
        stream: impl FnOnce(&SpeechRequest, &mut dyn FnMut(&[f32]) -> Flow) -> Result<(), String>,
    ) -> Result<(), String> {
        let root = base_files();
        let client = ServerSide::new(root.path(), Build::Cpu, "Q4_K_M", false)?;
        let req = Engine::server_request(ENGINE, &Say {
            text: "test", lang: "en", speaker: None, reference: Some((&[0.1; 64], None)),
            instruct: None, seed: 1, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 10,
        })?;
        client.request(stop, |_, models, _| {
            start()?;
            Ok(FakeServer::new(models, "Q4_K_M", false))
        }, |_, stall| Engine::stream_base(req, stall, stop, Some(&|_| panic!("late or empty audio")), stream)).map(drop)
    }

    pub(crate) fn transfer_request(stress: bool, say: &Say) -> SpeechRequest {
        prepared_request(stress, say, |request| request)
    }

    pub(crate) fn prepared_request(
        stress: bool, say: &Say, prepare: impl FnOnce(SpeechRequest) -> SpeechRequest,
    ) -> SpeechRequest {
        let root = base_files();
        let client = ServerSide::new(root.path(), Build::Cpu, "Q4_K_M", stress).unwrap();
        let req = prepare(Engine::server_request(client.id, say).unwrap());
        let stop = AtomicBool::new(false);
        client.request(&stop, |_, models, _| Ok(FakeServer::new(models, "Q4_K_M", stress)), |_, stall| {
            let mut sent = None;
            let pcm = Engine::stream_base(req, stall, &stop, None, |request, emit| {
                sent = Some(request.clone());
                assert_eq!(emit(&[0.1, 0.2]), Flow::Continue);
                Ok(())
            })?;
            assert_eq!(pcm, [0.1, 0.2]);
            Ok(sent.unwrap())
        }).unwrap()
    }

    #[test]
    fn native_init_guards_only_the_selected_device_and_preserves_defaults() {
        use speech_sys::hw::{GpuCard, GpuReport};

        let root = Path::new("models");
        for kind in [Talker::CustomVoice, Talker::VoiceDesign] {
            for default in [false, true] {
                let check = |build, name: &str, cc: Option<&str>, required| {
                    Engine::load_with(root, build, "Q4_K_M", kind, false,
                        |_, _, _, _| panic!("native routed to server"),
                        |_, selected, path, stress, expected| {
                            assert_eq!(selected, build);
                            assert!(!stress);
                            if matches!(kind, Talker::CustomVoice) {
                                assert_eq!(expected, "custom_voice");
                                assert!(path.ends_with(QUANTS[0].1));
                            } else {
                                assert_eq!(expected, "voice_design");
                                assert_eq!(path, design_talker(root, "Q4_K_M"));
                            }
                            let talker = cstring(&path.to_string_lossy(), "talker")?;
                            let target = NativeDevice { build: selected, ordinal: 0, target: None, compute: None };
                            init_native(&target, &talker, c"codec", None, |p| {
                                p.abi_version = ABI_VERSION;
                                p.clamp_fp16 = default;
                                p.use_fa = !default;
                                p.max_batch = 13;
                                p.codec_chunk_sec = 2.5;
                                p.lora_scale = 0.75;
                            }, || {
                                assert!(matches!(selected, Build::Cuda12 | Build::Cuda13));
                                GpuReport {
                                    compute: cc.map(str::to_string),
                                    cards: vec![GpuCard { index: 1, name: "Turing".into(), memory_mb: 8192 }],
                                    ..GpuReport::default()
                                }
                            }, |p| {
                                assert_eq!(p.abi_version, 7);
                                assert_eq!(p.talker_path, talker.as_ptr());
                                assert_eq!(unsafe { CStr::from_ptr(p.codec_path) }, c"codec");
                                assert_eq!(unsafe { CStr::from_ptr(p.device) }.to_bytes(), name.as_bytes());
                                assert_eq!(p.clamp_fp16, default || required, "{selected:?} {cc:?}");
                                assert_eq!(p.use_fa, !default);
                                assert_eq!((p.max_batch, p.codec_chunk_sec), (13, 2.5));
                                assert!(p.lora_path.is_null());
                                assert_eq!(p.lora_scale, 0.75);
                            })
                        },
                    ).unwrap();
                };
                check(Build::Vulkan, "Vulkan0", None, true);
                check(Build::Cpu, "CPU", None, false);
                check(Build::Metal, "MTL0", None, false);
                for build in [Build::Cuda12, Build::Cuda13] {
                    check(build, "CUDA0", Some("7.5"), true);
                    for cc in [Some("8.0"), Some("10.0"), None, Some("7"), Some("7.x"), Some("7.5.1"), Some("0.0")] {
                        check(build, "CUDA0", cc, false);
                    }
                    check(build, "CUDA0", Some("7.5"), true);
                }
            }
        }
    }

    #[test]
    fn base_requests_stay_on_the_selected_server_without_native_precision_options() {
        let root = base_files();
        let reference = [0.25, -0.25];
        for build in [Build::Vulkan, Build::Cuda12, Build::Cuda13, Build::Cpu, Build::Metal] {
            for stress in [false, true] {
                let client = Engine::load_with(root.path(), build, "Q4_K_M", Talker::Base, stress,
                    ServerSide::<FakeServer>::new, |_, _, _, _, _| panic!("Base routed to native"),
                ).unwrap();
                let id = if stress { ENGINE_STRESS } else { ENGINE };
                assert_eq!(client.build, build);
                assert_eq!(client.id, id);
                for transcript in [None, Some("пример")] {
                    let say = Say {
                        text: "Текст.", lang: "ru", speaker: None, reference: Some((&reference, transcript)),
                        instruct: None, seed: u32::MAX as u64 + 8, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 300,
                    };
                    let req = Engine::server_request(client.id, &say).unwrap();
                    assert_eq!(req.model, id);
                    assert_eq!(req.input, say.text);
                    assert_eq!(req.language.as_deref(), Some("russian"));
                    assert_eq!(req.reference_text.as_deref(), transcript);
                    let Some(ServerVoiceRef::Wav(wav)) = req.voice_ref else { panic!("missing reference") };
                    assert_eq!(wav, crate::audio::wavio::encode_wav(&reference, SAMPLE_RATE as i32, 1));
                    let mut options = json!({"seed":"7", "temperature":0.7f32, "top_k":50, "top_p":0.9f32, "max_tokens":300});
                    if transcript.is_none() {
                        options["x_vector_only_mode"] = json!(true);
                    }
                    assert_eq!(Value::Object(req.options), options);
                }
            }
        }
    }

    #[test]
    fn warm_base_resolves_each_phrase_and_unloads_only_the_last_server_used() {
        let root = base_files();
        let models = root.path();
        let stop = AtomicBool::new(false);
        let key = acpp::backend_key(Build::Cpu.backend());
        for stress in [false, true] {
            let id = if stress { ENGINE_STRESS } else { ENGINE };
            let client = ServerSide::new(models, Build::Cpu, "Q4_K_M", stress).unwrap();
            let first = FakeServer::new(models, "Q4_K_M", stress);
            let replacement = FakeServer::new(models, "Q4_K_M", stress);
            client.validate_load(&stop, |_, _, _| {
                assert!(acpp::try_one_at_a_time(key).is_none());
                Ok(first.clone())
            }).unwrap();
            assert!(client.last.lock().unwrap().is_none());
            assert!(first.sessions.lock().unwrap().is_empty());
            let mut calls = 0;
            for running in [&first, &first, &replacement] {
                client.request(&stop, |selected, weights, _| {
                    assert!(acpp::try_one_at_a_time(key).is_none());
                    assert_eq!(selected.root, repo_root(models).unwrap());
                    assert_eq!(weights, models);
                    assert_eq!(selected.build, Build::Cpu);
                    assert_eq!(selected.id, id);
                    calls += 1;
                    Ok(running.clone())
                }, |server, stall| {
                    assert!(acpp::try_one_at_a_time(key).is_none());
                    assert!(std::ptr::eq(server, running.as_ref()));
                    assert_eq!(stall, SPEECH_STALL);
                    Ok(())
                }).unwrap();
            }
            assert_eq!(calls, 3);
            assert_eq!(*first.sessions.lock().unwrap(), [id, id]);
            assert_eq!(*replacement.sessions.lock().unwrap(), [id]);
            let cancelled = client.request(&stop, |_, _, _| {
                stop.store(true, Ordering::SeqCst);
                Ok(first.clone())
            }, |_, _| -> Result<(), String> { panic!("streamed after cancellation") });
            assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
            stop.store(false, Ordering::SeqCst);
            assert_eq!(*first.sessions.lock().unwrap(), [id, id]);
            let failed = client.request(&stop, |_, _, _| Err("server ended".into()), |_, _| -> Result<(), String> {
                panic!("used a stale connection")
            });
            assert_eq!(failed.unwrap_err(), "server ended");
            drop(client);
            assert!(first.unloaded.lock().unwrap().is_empty());
            assert_eq!(*replacement.unloaded.lock().unwrap(), [id]);
        }
    }

    #[test]
    fn base_checks_both_the_selection_and_the_returned_checkpoint_before_streaming() {
        let root = base_files();
        let models = root.path();
        let select = |quant| std::fs::write(models.join("active.json"), json!({"qwen_tts_quant": quant}).to_string()).unwrap();
        let stop = AtomicBool::new(false);
        let client = ServerSide::new(models, Build::Cpu, "Q4_K_M", false).unwrap();
        let q4 = FakeServer::new(models, "Q4_K_M", false);
        let q8 = FakeServer::new(models, "Q8_0", false);
        let no_stream = |_: &FakeServer, _| -> Result<(), String> { panic!("streamed with the wrong quantisation") };
        assert!(client.validate_load(&stop, |_, _, _| Ok(q8.clone())).unwrap_err().contains("Q8_0"));
        client.validate_load(&stop, |_, _, _| Ok(q4.clone())).unwrap();
        client.request(&stop, |_, _, _| Ok(q4.clone()), |_, _| Ok(())).unwrap();
        let wrong_path = client.request(&stop, |_, _, _| {
            select("Q8_0");
            let changed = FakeServer::new(models, &crate::engines::models::qwen_quant(models), false);
            select("Q4_K_M");
            Ok(changed)
        }, no_stream);
        assert!(wrong_path.unwrap_err().contains("Q8_0"));
        let changed = client.request(&stop, |_, _, _| {
            select("Q8_0");
            Ok(q4.clone())
        }, no_stream);
        assert!(changed.unwrap_err().contains("quantisation changed"));
        let already_changed = client.request(&stop, |_, _, _| panic!("replaced the server"), no_stream);
        assert!(already_changed.unwrap_err().contains("quantisation changed"));
        drop(client);
        assert_eq!(*q4.sessions.lock().unwrap(), [ENGINE]);
        assert!(q8.sessions.lock().unwrap().is_empty());
        assert_eq!(*q4.unloaded.lock().unwrap(), [ENGINE]);
        assert!(q8.unloaded.lock().unwrap().is_empty());
        let fresh = ServerSide::new(models, Build::Cpu, "Q8_0", false).unwrap();
        fresh.validate_load(&stop, |_, _, _| Ok(q8.clone())).unwrap();
        fresh.request(&stop, |_, _, _| Ok(q8.clone()), |_, _| Ok(())).unwrap();
    }

    #[test]
    fn base_rejects_wrong_adapter_rate_and_missing_weights_without_losing_the_next_phrase() {
        let root = base_files();
        let models = root.path();
        let stop = AtomicBool::new(false);
        for stress in [false, true] {
            let client = ServerSide::new(models, Build::Cpu, "Q4_K_M", stress).unwrap();
            let valid = FakeServer::new(models, "Q4_K_M", stress);
            let reject = |bad: &Arc<FakeServer>| {
                assert!(client.validate_load(&stop, |_, _, _| Ok(bad.clone())).is_err());
                let result = client.request(&stop, |_, _, _| Ok(bad.clone()), |_, _| -> Result<(), String> {
                    panic!("streamed an invalid Base model")
                });
                assert!(result.is_err());
                assert!(bad.sessions.lock().unwrap().is_empty());
                assert!(client.last.lock().unwrap().is_none());
            };
            let mut wrong = FakeServer::new(models, "Q4_K_M", !stress);
            reject(&wrong);
            Arc::get_mut(&mut wrong).unwrap().model.id = client.id.to_string();
            reject(&wrong);
            let mut wrong_rate = FakeServer::new(models, "Q4_K_M", stress);
            Arc::get_mut(&mut wrong_rate).unwrap().model.output_rate = Some(16_000);
            reject(&wrong_rate);
            let mut wrong_options = FakeServer::new(models, "Q4_K_M", stress);
            Arc::get_mut(&mut wrong_options).unwrap().model.default_request_options.insert("x_vector_only_mode".into(), json!(true));
            reject(&wrong_options);
            let checkpoint = if stress { dir(models).join(STRESS_LORA) } else { valid.model.path.clone() };
            for file in [checkpoint, dir(models).join(CODEC)] {
                std::fs::remove_file(&file).unwrap();
                reject(&valid);
                std::fs::File::create(file).unwrap();
            }
            client.validate_load(&stop, |_, _, _| Ok(valid.clone())).unwrap();
            client.request(&stop, |_, _, _| Ok(valid.clone()), |_, _| Ok(())).unwrap();
        }
    }

    #[test]
    fn cancelling_a_waiting_base_phrase_skips_lookup_and_stream() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use std::sync::mpsc::{channel, RecvTimeoutError};

        let root = base_files();
        let client = ServerSide::<FakeServer>::new(root.path(), Build::Cpu, "Q4_K_M", false).unwrap();
        let stop = AtomicBool::new(false);
        let (ready, waiting) = channel();
        let (done, result) = channel();
        let deadline = Duration::from_secs(5);
        std::thread::scope(|scope| {
            let held = acpp::one_at_a_time(acpp::backend_key(Build::Cpu.backend()));
            scope.spawn(|| {
                ready.send(()).unwrap();
                let spoken: Result<(), String> = client.request(&stop, |_, _, _| panic!("started server"), |_, _| panic!("streamed"));
                done.send(spoken).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            let before = result.recv_timeout(Duration::from_millis(150));
            stop.store(true, Ordering::SeqCst);
            let cancelled = result.recv_timeout(deadline);
            drop(held);
            assert_eq!(before, Err(RecvTimeoutError::Timeout));
            assert_eq!(cancelled.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        assert!(client.last.lock().unwrap().is_none());
    }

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

    /// Run separately on each voicing backend selected in QWEN_ROOT, with a 24 kHz QWEN_REF.
    #[test]
    #[ignore = "needs all four Qwen talkers, native library and audio.cpp server"]
    fn live_qwen_takes_are_finite_and_nonzero() {
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _servers = StopServers;
        let root = PathBuf::from(std::env::var("QWEN_ROOT").expect("QWEN_ROOT"));
        let build = build(&root).unwrap();
        let quant = crate::engines::models::qwen_quant(&root);
        let (reference, rate) = crate::audio::wavio::read_mono_f32(Path::new(&std::env::var("QWEN_REF").expect("QWEN_REF"))).unwrap();
        assert_eq!(rate, SAMPLE_RATE);
        let mut say = Say {
            text: "Сегодня вечером мы встретимся у моста.", lang: "ru", speaker: Some("ryan"), reference: None,
            instruct: None, seed: 42, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 0,
        };
        let check = |engine: Engine, say: &Say| {
            let pcm = engine.speak(say, None).unwrap();
            assert!(pcm.iter().all(|s| s.is_finite()), "{build:?}: non-finite PCM");
            assert!(pcm.iter().any(|&s| s != 0.0), "{build:?}: empty or silent PCM");
        };
        check(Engine::load(&root, build, &quant, false, false).unwrap(), &say);
        say.speaker = None;
        say.instruct = Some("A calm low male voice.");
        check(Engine::load_design(&root, build, &quant).unwrap(), &say);
        say.instruct = None;
        say.reference = Some((&reference, None));
        for stress in [false, true] {
            check(Engine::load(&root, build, &quant, true, stress).unwrap(), &say);
        }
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
