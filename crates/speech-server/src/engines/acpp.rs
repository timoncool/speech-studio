//! The studio's audiocpp_server (audio.cpp, through Dub Studio's crate `acpp-server`: `SERVERS`, one process per
//! build): CrisperWhisper, Parakeet TDT v3 and Nemotron 3.5 recognition, Nemotron 3 Diarization, and Higgs Audio v3
//! and Supertonic 3 voicing, with the models on disk now. The same server and
//! layout as Dub Studio's, so a model of one program serves the other.

use base64::Engine as _;
use acpp_server::asset::Build;
use acpp_server::{AcppError, Backend, Flow, ModelEntry, Server, ServerConfig, SpeechRequest, VoiceRef};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub use speech_engines::acpp::*;

/// How long a start may take before the server answers `/health` (it loads no model at start).
const READY_WITHIN: Duration = Duration::from_secs(60);
/// The longest wait for the next piece of a phrase; the first one also waits for Higgs to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);

pub(super) const TRANSPORT_ERROR: &str = "audiocpp_server transport: ";

/// A private current-thread runtime drops the socket and the connection driver before the caller releases the gate.
pub(super) fn request_local(url: &str, body: Option<&Value>, timeout: Duration, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| format!("HTTP runtime: {e}"))?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .build().map_err(|e| format!("HTTP client: {e}"))?;
        let request = match body {
            Some(body) => client.post(url).json(body),
            None => client.get(url),
        };
        let receive = async {
            let response = request.send().await.map_err(|e| format!("{TRANSPORT_ERROR}{e}"))?;
            let status = response.status();
            if !status.is_success() {
                let reason = match response.bytes().await {
                    Ok(bytes) => String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).into_owned(),
                    Err(e) => e.to_string(),
                };
                return Err(format!("audiocpp_server answered {status}: {reason}"));
            }
            response.bytes().await.map(|b| b.to_vec()).map_err(|e| format!("{TRANSPORT_ERROR}{e}"))
        };
        tokio::select! {
            biased;
            _ = async {
                while !cancel.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            } => Err(crate::jobs::CANCELLED.into()),
            result = receive => result,
        }
    })
}

pub(super) fn request_wav(url: &str, body: &Value, timeout: Duration, cancel: &AtomicBool) -> Result<Vec<f32>, String> {
    request_wav_rate(url, body, timeout, cancel).map(|(samples, _)| samples)
}

pub(super) fn request_wav_rate(url: &str, body: &Value, timeout: Duration, cancel: &AtomicBool) -> Result<(Vec<f32>, u32), String> {
    let bytes = request_local(url, Some(body), timeout, cancel)?;
    let mut file = tempfile::Builder::new().prefix("acpp-").suffix(".wav").tempfile().map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, &bytes).map_err(|e| e.to_string())?;
    let (samples, rate) = crate::audio::wavio::read_mono_f32(file.path())?;
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    if rate == 0 || samples.is_empty() {
        return Err("audiocpp_server: invalid WAV".into());
    }
    Ok((samples, rate))
}

/// The server serves one request at a time: a second one arriving while a phrase streams makes it drop the first, which
/// reaches the window as «audiocpp_server stream: request or response body error». Every call into one server — speech,
/// recognition, a task, an unload — passes the gate of that server, so a phrase keeps its stream while a take check runs
/// beside it, while a recognition on another server (another stage device) does not wait for the voicing. The guard
/// lives as long as the request does.
fn gates() -> &'static std::sync::Mutex<std::collections::HashMap<String, &'static std::sync::Mutex<()>>> {
    static GATES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, &'static std::sync::Mutex<()>>>> = std::sync::OnceLock::new();
    GATES.get_or_init(|| {
        // Every backend a server can run on gets its gate before the first request: an unload takes each running
        // server's gate in turn and must not miss a server whose build made its gate after the unload looked around.
        let mut gates = std::collections::HashMap::new();
        for backend in [Backend::Cuda, Backend::Vulkan, Backend::Cpu, Backend::Metal] {
            let gate: &'static std::sync::Mutex<()> = Box::leak(Box::new(std::sync::Mutex::new(())));
            gates.insert(backend_key(backend).to_string(), gate);
        }
        std::sync::Mutex::new(gates)
    })
}

/// The name of a backend's server gate: one process per backend, whatever build (`cuda13`/`cuda12`) started it.
pub(crate) fn backend_key(backend: Backend) -> &'static str {
    match backend {
        Backend::Cuda => "cuda",
        Backend::Vulkan => "vulkan",
        Backend::Cpu => "cpu",
        Backend::Metal => "metal",
    }
}

fn gate(key: &str) -> &'static std::sync::Mutex<()> {
    let mut gates = gates().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(gate) = gates.get(key) {
        return gate;
    }
    let gate: &'static std::sync::Mutex<()> = Box::leak(Box::new(std::sync::Mutex::new(())));
    gates.insert(key.to_string(), gate);
    gate
}

/// Waits for the request in flight on the same server, if any, and keeps the caller alone until the guard is dropped.
pub(crate) fn one_at_a_time(key: &str) -> std::sync::MutexGuard<'static, ()> {
    gate(key).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn try_one_at_a_time(key: &str) -> Option<std::sync::MutexGuard<'static, ()>> {
    match gate(key).try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// The same, but a caller that is cancelled while the gate is held by someone else stops waiting instead of sitting
/// through the 20 s the voicing guard gives a cancel: returning from `speak` is what tells the guard the phrase ended.
pub(crate) fn one_at_a_time_or_cancel(key: &str, cancel: &AtomicBool) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    let gate = gate(key);
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        match gate.try_lock() {
            Ok(guard) => return Ok(guard),
            // a panic while another call held the gate poisoned it: the mutex itself is free, take it as `lock` does
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub use speech_setup::build::{build_for, component, runtime_component};

/// The server program of a build: env SPEECH_STUDIO_AUDIOCPP_SERVER, else `tools/<build folder>` of the program.
pub fn exe(repo_root: &Path, build: Build) -> PathBuf {
    if let Some(p) = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER") {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
    repo_root.join("tools").join(build.folder()).join(name)
}

/// The CUDA libraries a CUDA build imports that are in none of the places they come to: beside the program, the CUDA
/// 13 runtime component (`models/higgs-engine`), the CUDA 12.9 one (`models/cuda12-runtime`).
pub fn missing_libraries(repo_root: &Path, build: Build) -> Vec<&'static str> {
    let beside = repo_root.join("tools").join(build.folder());
    let cuda13 = repo_root.join("models").join("higgs-engine");
    let cuda12 = repo_root.join("models").join("cuda12-runtime");
    acpp_server::asset::missing_libraries(build, &[&beside, &cuda13, &cuda12])
}

/// Nemotron 3 Diarization, which the server reads as it is: env SPEECH_STUDIO_SORTFORMER, else
/// `<models>/nemotron-diar/nemotron3_diar_v3.onnx`.
pub fn diar_onnx(models_root: &Path) -> PathBuf {
    std::env::var_os("SPEECH_STUDIO_SORTFORMER")
        .map(PathBuf::from)
        .unwrap_or_else(|| models_root.join(dub_asr::DIAR_MODEL_DIR).join(dub_asr::DIAR_MODEL_FILE))
}

/// The Higgs GGUF of the quantization the settings pick.
pub fn higgs_gguf(models_root: &Path) -> PathBuf {
    let (dir, quant) = crate::engines::models::resolve_tts(models_root, &crate::engines::models::load_selection(models_root));
    dir.join(format!("{quant}.gguf"))
}

/// Whether the speech in `piece` (16 kHz mono, the phrase's last seconds up to its end) sounds like a finished turn, by
/// Smart Turn v3.2 on the server the voicing engines use (the same build, no second copy for a 32 MB model): the
/// model's probability, finished when it is over `threshold`. The audio goes inline as Base64 WAV, no file on disk.
pub fn turn_finished(repo_root: &Path, models_root: &Path, piece: &[f32], threshold: f64, stop: &AtomicBool, live_backend: Option<Backend>) -> Result<(bool, f64), String> {
    let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
    smart_turn_under_gate(build.backend(), live_backend, stop, threshold, |held| {
        let server = server_under_gate(repo_root, models_root, build, SMART_TURN, held)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(crate::audio::wavio::encode_wav(piece, 16_000, 1));
        let answer = server
            .run_task(SMART_TURN, serde_json::json!({ "audio_base64": encoded, "options": { "threshold": threshold.to_string() } }), stop)
            .map_err(|e| localize(&e))?;
        let data = answer.get("custom_schema_output").or_else(|| answer.get("result").and_then(|r| r.get("custom_schema_output"))).and_then(|o| o.get("data"));
        data.and_then(|d| d.get("probability")).and_then(Value::as_f64).ok_or_else(|| format!("Smart Turn answered without a probability: {answer}"))
    })
}

#[cfg(test)]
pub(crate) fn smart_turn_request(
    backend: Backend, live_backend: Option<Backend>, stop: &AtomicBool, threshold: f64,
    request: impl FnOnce() -> Result<f64, String>,
) -> Result<(bool, f64), String> {
    smart_turn_under_gate(backend, live_backend, stop, threshold, |_| request())
}

fn smart_turn_under_gate(
    backend: Backend, live_backend: Option<Backend>, stop: &AtomicBool, threshold: f64,
    request: impl FnOnce(&MutexGuard<'_, ()>) -> Result<f64, String>,
) -> Result<(bool, f64), String> {
    let key = backend_key(backend);
    // The listener cannot release its own gate until this decision lets it finish the stream.
    if live_backend.map(backend_key) == Some(key) {
        return Err(format!("Live ASR ↔ Smart Turn · audio.cpp/{key}"));
    }
    let p = with_server_gate(backend, Some(stop), request)?;
    Ok((p > threshold, p))
}

/// Every model the server can carry now: the catalogue of `speech_engines::acpp`, with Higgs at the quantization the
/// settings pick and the diarization ONNX its constants name, each left out when its file is not on disk.
fn models(models_root: &Path) -> Vec<ModelEntry> {
    let higgs = higgs_gguf(models_root);
    let diar = diar_onnx(models_root);
    let mut models = speech_engines::acpp::server_models(
        models_root,
        higgs.is_file().then_some(higgs.as_path()),
        diar.is_file().then_some(diar.as_path()),
    );
    let quant = crate::engines::models::qwen_quant(models_root);
    for stress in [false, true] {
        if let Some(qwen) = speech_engines::qwen::server_model(models_root, &quant, stress) {
            models.push(qwen);
        }
    }
    models
}

fn config(repo_root: &Path, models_root: &Path, build: Build) -> ServerConfig {
    ServerConfig {
        exe: exe(repo_root, build),
        backend: build.backend(),
        device: 0,
        threads: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8).min(16),
        models: models(models_root),
        data_dir: repo_root.join("logs").join(build.folder()),
        log: false,
    }
}

/// The running server of this build carrying `model`: the one there is, or a new one in its place when the models
/// on disk changed or the process ended. An error, before the program starts, when the processor lacks the build's
/// floor, the program or its CUDA libraries are missing, or `model` is not on disk.
pub fn server(repo_root: &Path, models_root: &Path, build: Build, model: &str) -> Result<Arc<Server>, String> {
    server_or_cancel(repo_root, models_root, build, model, None)
}

pub(crate) fn server_or_cancel(
    repo_root: &Path, models_root: &Path, build: Build, model: &str, stop: Option<&AtomicBool>,
) -> Result<Arc<Server>, String> {
    with_server_gate(build.backend(), stop, |held| server_under_gate(repo_root, models_root, build, model, held))
}

fn with_server_gate<T>(
    backend: Backend, stop: Option<&AtomicBool>, request: impl FnOnce(&MutexGuard<'_, ()>) -> Result<T, String>,
) -> Result<T, String> {
    let key = backend_key(backend);
    let held = match stop {
        Some(stop) => one_at_a_time_or_cancel(key, stop)?,
        None => one_at_a_time(key),
    };
    if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(crate::jobs::CANCELLED.to_string());
    }
    request(&held)
}

/// The caller owns the gate of `build.backend()` through the request. Reading the catalogue before taking
/// that gate could replace a newer server with a configuration that went stale while waiting.
pub(crate) fn server_under_gate(
    repo_root: &Path, models_root: &Path, build: Build, model: &str, _held: &MutexGuard<'_, ()>,
) -> Result<Arc<Server>, String> {
    let config = config(repo_root, models_root, build);
    if !config.exe.is_file() {
        return Err(t!("acpp-no-server", path = config.exe.display().to_string()));
    }
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        let missing = missing_libraries(repo_root, build);
        if !missing.is_empty() {
            return Err(t!("acpp-no-libraries", files = missing.join(", ")));
        }
    }
    if !config.models.iter().any(|m| m.id == model) {
        return Err(t!("acpp-no-model", model = model.to_string()));
    }
    let server = acpp_server::SERVERS.get(&config, READY_WITHIN, &|_| {}).map_err(|e| localize(&e))?;
    tracing::info!("audiocpp_server {} ({build:?}) carries {:?}", server.pid(), config.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
    Ok(server)
}

/// Frees the memory of these models on every running server; their next request loads them again.
pub fn unload(ids: &[&str]) {
    // The unload is a request to each running server: freeing a model while a phrase streams drops that phrase. Each
    // server is unloaded under its own gate, which is released before the next one is waited for, so an idle card does
    // not sit behind a busy processor.
    for backend in [Backend::Cuda, Backend::Vulkan, Backend::Cpu, Backend::Metal] {
        let Some(server) = acpp_server::SERVERS.running(backend) else { continue };
        let present: Vec<&str> = ids.iter().copied().filter(|id| server.config().models.iter().any(|m| m.id == *id)).collect();
        if present.is_empty() {
            continue;
        }
        let _one = one_at_a_time(backend_key(backend));
        if let Err(e) = server.unload(&present) {
            tracing::error!("[ERROR] audiocpp_server {} did not unload {present:?}: {e}", server.pid());
        }
    }
}

#[derive(Default)]
pub(super) struct PendingUnloads {
    cpu: Arc<UnloadPool>,
    accelerator: Arc<UnloadPool>,
}

impl PendingUnloads {
    pub(super) fn pool(&self, backend: Backend) -> &Arc<UnloadPool> {
        // The servers have separate gates, but CUDA and Vulkan can both address the same card (device 0).
        match backend {
            Backend::Cpu => &self.cpu,
            Backend::Cuda | Backend::Vulkan | Backend::Metal => &self.accelerator,
        }
    }
}

#[derive(Default)]
pub(super) struct UnloadPool {
    active: Mutex<usize>,
    idle: std::sync::Condvar,
}

pub(super) struct Unloading(Arc<UnloadPool>);

impl Drop for Unloading {
    fn drop(&mut self) {
        let mut active = self.0.active.lock().unwrap_or_else(|p| p.into_inner());
        *active -= 1;
        if *active == 0 {
            self.0.idle.notify_all();
        }
    }
}

impl UnloadPool {
    pub(super) fn register(self: &Arc<Self>) -> Unloading {
        *self.active.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Unloading(self.clone())
    }

    fn start(
        self: &Arc<Self>, unload: impl FnOnce() + Send + 'static,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        // The closure owns the registration even before spawn returns, including on failed spawn and unwind.
        let registered = self.register();
        spawn(Box::new(move || {
            let _registered = registered;
            if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(unload)) {
                let reason = cause.downcast_ref::<&str>().copied().or_else(|| cause.downcast_ref::<String>().map(String::as_str));
                tracing::error!("[ERROR] audiocpp_server unload panicked: {}", reason.unwrap_or("non-string panic"));
                std::panic::resume_unwind(cause);
            }
        }))
    }

    pub(super) fn is_idle(&self) -> bool {
        *self.active.lock().unwrap_or_else(|p| p.into_inner()) == 0
    }

    pub(super) fn wait(&self, check: impl Fn() -> Result<(), String>) -> Result<(), String> {
        loop {
            check()?;
            let active = self.active.lock().unwrap_or_else(|p| p.into_inner());
            if *active == 0 {
                return Ok(());
            }
            drop(self.idle.wait_timeout(active, Duration::from_millis(50)).unwrap_or_else(|p| p.into_inner()));
        }
    }
}

pub(super) static PENDING_UNLOADS: std::sync::LazyLock<PendingUnloads> = std::sync::LazyLock::new(PendingUnloads::default);

pub(crate) fn defer_unload(server: Arc<Server>, ids: &'static [&'static str]) {
    defer_unload_owned(server, ids.to_vec());
}

/// The same for one model: a recogniser let go on a Live stop knows only the id it was loaded with.
pub(crate) fn defer_unload_one(server: Arc<Server>, id: &'static str) {
    defer_unload_owned(server, vec![id]);
}

fn defer_unload_owned(server: Arc<Server>, ids: Vec<&'static str>) {
    let backend = server.config().backend;
    let pid = server.pid();
    let unload = move || {
        let _one = one_at_a_time(backend_key(backend));
        if let Err(e) = server.unload(&ids) {
            tracing::error!("[ERROR] audiocpp_server {} did not unload {ids:?}: {e}", server.pid());
        }
    };
    if let Err(e) = PENDING_UNLOADS.pool(backend).start(unload, |work| {
        std::thread::Builder::new().name("acpp-unload".into()).spawn(work)
    }) {
        tracing::error!("[ERROR] audiocpp_server {pid} could not start unload on {backend:?}: {e}");
    }
}

/// The server's error in the window's language; a cancel is the job's own cancel.
pub fn localize(e: &AcppError) -> String {
    match e {
        AcppError::Cancelled => crate::jobs::CANCELLED.to_string(),
        other => {
            let error = other.to_string();
            if out_of_memory(&error) {
                t!("acpp-out-of-memory", error = error)
            } else if error.contains(" backend requested but ") {
                t!("acpp-no-device", error = error)
            } else {
                t!("acpp-error", error = error)
            }
        }
    }
}

/// ggml names a graph or buffer it could not place in video memory this way.
fn out_of_memory(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("failed to allocate") || e.contains("out of memory") || e.contains("cudamalloc")
}

/// The build and model belong to the voice, but another user of the backend can replace its process
/// between phrases. The cached handle is for unloading, not for choosing the next request's server.
pub(super) struct SpeechServer<S = Server> {
    repo_root: PathBuf,
    models_root: PathBuf,
    build: Build,
    model: &'static str,
    current: Mutex<Arc<S>>,
}

impl SpeechServer {
    pub(super) fn load(repo_root: &Path, models_root: &Path, model: &'static str) -> Result<(Self, u32), String> {
        let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        Self::load_on(repo_root, models_root, build, model)
    }

    pub(super) fn load_on(repo_root: &Path, models_root: &Path, build: Build, model: &'static str) -> Result<(Self, u32), String> {
        let server = server(repo_root, models_root, build, model)?;
        let rate = server.speech_rate(model).map_err(|e| localize(&e))?;
        Ok((Self {
            repo_root: repo_root.to_path_buf(),
            models_root: models_root.to_path_buf(),
            build,
            model,
            current: Mutex::new(server),
        }, rate))
    }

    pub(super) fn refresh(&self, held: &MutexGuard<'_, ()>, stop: &AtomicBool) -> Result<Arc<Server>, String> {
        self.refresh_with(held, stop, server_under_gate)
    }
}

impl<S> SpeechServer<S> {
    pub(super) fn backend(&self) -> Backend {
        self.build.backend()
    }

    pub(super) fn current(&self) -> Arc<S> {
        self.current.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn refresh_with(
        &self, held: &MutexGuard<'_, ()>, stop: &AtomicBool,
        get: impl FnOnce(&Path, &Path, Build, &str, &MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
    ) -> Result<Arc<S>, String> {
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        let server = get(&self.repo_root, &self.models_root, self.build, self.model, held)?;
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = server.clone();
        Ok(server)
    }
}

/// Higgs Audio v3 on the server; dropping it frees its memory there.
pub struct Higgs {
    connection: SpeechServer,
    rate: u32,
    cancel: AtomicBool,
}

/// `src` as Higgs's codec takes a reference (`media::ref_for_higgs`), a quiet one raised to speech level, kept in the
/// studio's own cache under `cache`, by the source's path, size and time: never beside the source (a library folder, a
/// project, a neighbour's file). The key carries the level, so a reference cached at another level is made anew.
pub(crate) fn prepared_reference(cache: &Path, src: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let stamp = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = blake3::hash(format!("{}|{}|{stamp}|{REF_LEVEL_RMS}", src.display(), meta.len()).as_bytes()).to_hex()[..16].to_string();
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let dst = cache.join(format!("{key}.wav"));
    if !dst.is_file() {
        let shaped = cache.join(format!("{key}.shaped.wav"));
        crate::audio::media::ref_for_higgs(src, &shaped)?;
        let (mut x, sr) = crate::audio::wavio::read_mono_f32(&shaped)?;
        raise_quiet_reference(&mut x);
        dub_core::atomic::write(&dst, &crate::audio::wavio::encode_wav(&x, sr as i32, 1)).map_err(|e| format!("{}: {e}", dst.display()))?;
        std::fs::remove_file(&shaped).map_err(|e| format!("{}: {e}", shaped.display()))?;
    }
    Ok(dst)
}

/// RMS of a clone reference below which it is raised to it (−23 dBFS, the level of speech read for a recording):
/// Higgs speaks at the level of its reference, and a take of a speaker recorded far below it is too quiet to tell from
/// silence. A reference at or above the level is left as it is.
const REF_LEVEL_RMS: f32 = 0.0708;

/// Raises a quiet reference to [`REF_LEVEL_RMS`], its peaks kept under full scale.
fn raise_quiet_reference(x: &mut [f32]) {
    if x.is_empty() {
        return;
    }
    let rms = (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() as f32;
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if rms <= 0.0 || rms >= REF_LEVEL_RMS {
        return;
    }
    let gain = (REF_LEVEL_RMS / rms).min(0.99 / peak);
    if gain > 1.0 {
        x.iter_mut().for_each(|v| *v *= gain);
    }
}

/// Where the references prepared for Higgs are kept.
pub(crate) fn reference_cache(repo_root: &Path) -> PathBuf {
    repo_root.join("temp").join("higgs-refs")
}

/// How long a reference prepared for Higgs is kept without being made again.
const HIGGS_CACHE_KEEPS: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// The references prepared longer ago than `keeps` leave the cache: one still in use is made again from its source.
fn prune_higgs_cache(cache: &Path, keeps: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(cache) else { return };
    for file in entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "wav")) {
        let old = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > keeps);
        if old {
            if let Err(e) = std::fs::remove_file(&file) {
                tracing::warn!("the Higgs reference cache keeps {}: {e}", file.display());
            }
        }
    }
}

/// What a phrase dropped in the middle of its stream asks for: the same phrase again from its start, or no more
/// attempts — a phrase a live player already has the prefix of would be heard twice over it.
enum AfterDrop {
    Again,
    Stop,
}

/// A drop before the first piece asks for another attempt whoever the consumer is: it has nothing of the phrase yet.
fn after_drop(heard: usize, aloud: bool) -> AfterDrop {
    if heard == 0 || !aloud {
        AfterDrop::Again
    } else {
        AfterDrop::Stop
    }
}

impl Higgs {
    /// On the build of the voicing device chosen in the settings (`tts_backend`, else `local_backend`; «auto» — see
    /// [`build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Higgs, String> {
        let gguf = higgs_gguf(models_root);
        if !gguf.is_file() {
            return Err(t!("render-higgs-model-missing", path = gguf.display().to_string()));
        }
        let (connection, rate) = SpeechServer::load(repo_root, models_root, HIGGS)?;
        prune_higgs_cache(&reference_cache(repo_root), HIGGS_CACHE_KEEPS);
        Ok(Higgs { connection, rate, cancel: AtomicBool::new(false) })
    }

    fn server(&self) -> Arc<Server> {
        self.connection.current()
    }

    pub fn backend(&self) -> Backend {
        self.connection.backend()
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Stops the phrase being spoken at its next piece.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// One phrase, every piece to `piece` as it comes; the whole phrase in the answer. Without a reference the
    /// model speaks in its own voice. The engine closes a stream at the end of a phrase without its terminator now and
    /// then, which reaches this side as a body error, so a phrase dropped that way is asked again from the start; the
    /// pieces it already gave are taken back with `rewind` first, or the consumer's player would sound the prefix twice,
    /// and a server that ended is started again. A phrase played aloud as it comes is given up instead once a piece of
    /// it reached a live player: it has heard that prefix, and a second take would say the phrase again over it.
    pub fn speak(&self, text: &str, reference: Option<&Path>, reference_text: Option<&str>, options: Map<String, Value>, piece: &mut dyn FnMut(&[f32]), aloud: bool, rewind: &dyn Fn()) -> Result<Vec<f32>, String> {
        const ATTEMPTS: usize = 3;
        self.cancel.store(false, Ordering::SeqCst);
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        let speaking = one_at_a_time_or_cancel(backend_key(self.backend()), &self.cancel)?;
        let reference = reference.map(|r| prepared_reference(&reference_cache(&self.connection.repo_root), r)).transpose()?;
        let req = SpeechRequest {
            model: HIGGS.to_string(),
            input: text.to_string(),
            voice_ref: reference.map(VoiceRef::Path),
            reference_text: reference_text.filter(|t| !t.trim().is_empty()).map(str::to_string),
            language: None,
            options,
            stall: SPEECH_STALL,
        };
        let mut all = Vec::new();
        let mut ask = |server: &Server, all: &mut Vec<f32>| {
            server.speech_stream(&req, &self.cancel, &mut |d| {
                piece(d);
                all.extend_from_slice(d);
                Flow::Continue
            })
        };
        let mut server = self.connection.refresh(&speaking, &self.cancel)?;
        let mut attempt = 0;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.into());
            }
            attempt += 1;
            let dropped = match ask(&server, &mut all) {
                Ok(_) => return Ok(all),
                Err(AcppError::Cancelled) => return Err(crate::jobs::CANCELLED.into()),
                Err(e) => e,
            };
            if self.cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.into());
            }
            let heard = all.len();
            match after_drop(heard, aloud) {
                AfterDrop::Stop => return Err(localize(&dropped)),
                AfterDrop::Again if heard == 0 => {
                    tracing::warn!("audiocpp_server dropped the phrase before its first piece ({dropped}); attempt {attempt} of {ATTEMPTS}");
                }
                AfterDrop::Again => {
                    tracing::warn!("audiocpp_server dropped the phrase after {heard} samples ({dropped}); attempt {attempt} of {ATTEMPTS} from the start");
                    // the consumer's player keeps the dropped take's prefix until it is taken back, or the replay sounds twice
                    all.clear();
                    rewind();
                }
            }
            match server.check_alive() {
                // The server is gone: the next attempt needs it back, and its weights load again.
                Err(died) => {
                    if attempt >= ATTEMPTS {
                        return Err(localize(&died));
                    }
                    tracing::warn!("audiocpp_server ended ({died}); started again for another try");
                    server = self.connection.refresh(&speaking, &self.cancel)?;
                }
                Ok(()) if attempt >= ATTEMPTS => return Err(localize(&dropped)),
                Ok(()) => {}
            }
        }
    }
}

impl Drop for Higgs {
    fn drop(&mut self) {
        // Higgs is in the configuration of every build's server, but only the one it was loaded on carries its weights:
        // unloading it everywhere would wait for another stage's gate while tts_host holds the model swap.
        defer_unload(self.server(), &[HIGGS]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::out_of_memory;
    use super::{backend_key, one_at_a_time, try_one_at_a_time, with_server_gate, AtomicBool, Backend, Build, Ordering};
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;
    use std::io::{BufRead, Read, Write};
    use std::net::{TcpListener, TcpStream};

    pub(crate) fn receive(listener: &TcpListener) -> (TcpStream, String, Vec<u8>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        listener.set_nonblocking(true).unwrap();
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline, "missing request");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut reader = std::io::BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut length = 0;
        loop {
            let mut header = String::new();
            assert!(reader.read_line(&mut header).unwrap() > 0);
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (reader.into_inner(), line, body)
    }

    #[test]
    fn stalled_wav_headers_and_partial_bodies_release_the_socket_and_gate() {
        for partial in [false, true] {
            for cancelled in [false, true] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
                let stop = AtomicBool::new(false);
                let key = format!("wav-test-{partial}-{cancelled}");
                let request = |timeout| {
                    let _held = super::one_at_a_time_or_cancel(&key, &stop)?;
                    super::request_wav(&url, &serde_json::json!({}), timeout, &stop)
                };
                std::thread::scope(|scope| {
                    let peer = scope.spawn(|| {
                        let (mut socket, _, _) = receive(&listener);
                        if partial {
                            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 256\r\n\r\nRIFF").unwrap();
                        }
                        if cancelled {
                            stop.store(true, Ordering::SeqCst);
                        }
                        match socket.read(&mut [0; 1]) {
                            Ok(0) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                            other => panic!("socket still open: {other:?}"),
                        }
                    });
                    let timeout = if cancelled { Duration::from_secs(6) } else { Duration::from_millis(500) };
                    let error = request(timeout).unwrap_err();
                    if cancelled {
                        assert_eq!(error, crate::jobs::CANCELLED);
                    } else {
                        assert!(error.starts_with(super::TRANSPORT_ERROR), "{error}");
                    }
                    peer.join().unwrap();
                    assert!(try_one_at_a_time(&key).is_some());
                    stop.store(false, Ordering::SeqCst);
                    scope.spawn(|| {
                        let (mut socket, _, _) = receive(&listener);
                        let wav = crate::audio::wavio::encode_wav(&[0.25; 32], 44_100, 1);
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", wav.len()).unwrap();
                        socket.write_all(&wav).unwrap();
                    });
                    assert_eq!(request(Duration::from_secs(5)).unwrap().len(), 32);
                });
            }
        }
    }

    #[test]
    fn replacement_waits_for_both_cuda_builds_but_not_another_backend() {
        let deadline = Duration::from_secs(5);
        let catalogue = std::sync::atomic::AtomicUsize::new(1);
        let (ready, waiting) = channel();
        let (replaced, replacement) = channel();
        let (other, independent) = channel();
        std::thread::scope(|scope| {
            let active = one_at_a_time(backend_key(Build::Cuda12.backend()));
            scope.spawn(|| {
                ready.send(()).unwrap();
                let result = with_server_gate(Build::Cuda13.backend(), None, |_| {
                    assert!(try_one_at_a_time(backend_key(Backend::Cuda)).is_none());
                    Ok(catalogue.load(Ordering::SeqCst))
                });
                replaced.send(result).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            scope.spawn(|| {
                other.send(with_server_gate(Backend::Vulkan, None, |_| Ok(()))).unwrap();
            });
            let parallel = independent.recv_timeout(deadline);
            let before_release = replacement.recv_timeout(Duration::from_millis(150));
            catalogue.store(2, Ordering::SeqCst);
            drop(active);
            assert_eq!(parallel.unwrap(), Ok(()));
            assert_eq!(before_release, Err(RecvTimeoutError::Timeout));
            assert_eq!(replacement.recv_timeout(deadline).unwrap(), Ok(2));
        });
    }

    #[test]
    fn cancellation_before_and_during_server_wait_never_runs_the_constructor() {
        let stop = AtomicBool::new(true);
        let backend = Backend::Vulkan;
        let open = || with_server_gate(backend, Some(&stop), |_| -> Result<(), String> {
            panic!("a cancelled caller tried to replace the server")
        });
        assert_eq!(open().unwrap_err(), crate::jobs::CANCELLED);
        stop.store(false, Ordering::SeqCst);
        let (ready, waiting) = channel();
        let (send, result) = channel();
        let deadline = Duration::from_secs(5);
        std::thread::scope(|scope| {
            let active = one_at_a_time(backend_key(backend));
            scope.spawn(|| {
                ready.send(()).unwrap();
                send.send(open()).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            let before_stop = result.recv_timeout(Duration::from_millis(150));
            stop.store(true, Ordering::SeqCst);
            let cancelled = result.recv_timeout(deadline);
            drop(active);
            assert_eq!(before_stop, Err(RecvTimeoutError::Timeout));
            assert_eq!(cancelled.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        stop.store(false, Ordering::SeqCst);
        assert_eq!(with_server_gate(backend, Some(&stop), |_| Ok(1)), Ok(1));
    }

    #[test]
    fn a_failed_or_panicking_constructor_releases_the_backend() {
        let backend = Backend::Vulkan;
        let failed = with_server_gate(backend, None, |_| Err::<(), _>("missing model".to_string()));
        assert_eq!(failed.unwrap_err(), "missing model");
        let panicked = std::panic::catch_unwind(|| {
            with_server_gate(backend, None, |_| -> Result<(), String> { panic!("constructor") })
        });
        assert!(panicked.is_err());
        let stop = AtomicBool::new(false);
        let recovered = with_server_gate(backend, Some(&stop), |_| {
            let gate = super::gate(backend_key(backend));
            assert!(gate.is_poisoned());
            gate.clear_poison();
            Ok(())
        });
        assert_eq!(recovered, Ok(()));
    }

    #[test]
    fn warm_speech_tracks_the_catalogue_and_reconnects_under_the_same_guard() {
        use super::{Arc, Mutex, SpeechServer, HIGGS, SUPERTONIC};
        use std::path::Path;

        let mut running = Arc::new(vec![SUPERTONIC]);
        let client = |model| SpeechServer {
            repo_root: "studio".into(),
            models_root: "weights".into(),
            build: Build::Cpu,
            model,
            current: Mutex::new(running.clone()),
        };
        let supertonic = client(SUPERTONIC);
        let stop = AtomicBool::new(false);
        let speak = |client: &SpeechServer<Vec<&'static str>>, running: &Arc<Vec<&'static str>>| {
            with_server_gate(client.backend(), Some(&stop), |held| {
                let server = client.refresh_with(held, &stop, |repo, models, build, model, guard| {
                    assert!(std::ptr::eq(held, guard));
                    assert!(matches!(build, Build::Cpu));
                    assert!(try_one_at_a_time(backend_key(build.backend())).is_none());
                    assert_eq!((repo, models), (Path::new("studio"), Path::new("weights")));
                    assert!(running.contains(&model));
                    Ok(running.clone())
                })?;
                assert!(Arc::ptr_eq(&server, running));
                assert!(Arc::ptr_eq(&client.current(), running));
                Ok(())
            }).unwrap();
        };
        speak(&supertonic, &running);
        let old = supertonic.current();
        let higgs = client(HIGGS);
        with_server_gate(higgs.backend(), None, |held| {
            running = Arc::new(vec![SUPERTONIC, HIGGS]);
            higgs.refresh_with(held, &stop, |_, _, _, model, _| {
                assert_eq!(model, HIGGS);
                Ok(running.clone())
            })?;
            Ok(())
        }).unwrap();
        speak(&supertonic, &running);
        assert!(!Arc::ptr_eq(&supertonic.current(), &old));
        speak(&supertonic, &running);
        with_server_gate(higgs.backend(), Some(&stop), |held| {
            let failed = higgs.refresh_with(held, &stop, |_, _, _, _, _| Err("server ended".into()));
            assert_eq!(failed.unwrap_err(), "server ended");
            assert!(Arc::ptr_eq(&higgs.current(), &running));
            stop.store(true, Ordering::SeqCst);
            let cancelled = higgs.refresh_with(held, &stop, |_, _, _, _, _| panic!("restarted after cancellation"));
            assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
            stop.store(false, Ordering::SeqCst);
            running = Arc::new(vec![SUPERTONIC, HIGGS]);
            let fresh = higgs.refresh_with(held, &stop, |_, _, _, _, _| Ok(running.clone()))?;
            assert!(Arc::ptr_eq(&fresh, &higgs.current()));
            Ok(())
        }).unwrap();
        speak(&supertonic, &running);
    }

    #[test]
    fn smart_turn_holds_the_gate_for_the_request_and_releases_it_on_error() {
        use super::{backend_key, gate, smart_turn_request, AtomicBool, Backend};

        let backend = Backend::Metal;
        let gate = gate(backend_key(backend));
        let stop = AtomicBool::new(false);
        let result = smart_turn_request(backend, None, &stop, 0.5, || {
            assert!(matches!(gate.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            Err("server unavailable".into())
        });
        assert_eq!(result.unwrap_err(), "server unavailable");
        assert!(gate.try_lock().is_ok());
    }

    fn touch(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap();
    }

    /// Qwen3-TTS enters the same server's configuration at the quantisation the settings picked: the plain Base
    /// talker and the Russian-stress one, both on the performance preset with the voice-prompt cache.
    #[test]
    fn qwen_enters_the_server_configuration_with_cuda_perf_and_the_voice_cache() {
        let root = tempfile::tempdir().unwrap();
        let qwen = root.path().join(speech_engines::qwen::DIR);
        touch(&qwen.join("qwen-talker-1.7b-base-Q4_K_M.gguf"));
        touch(&qwen.join(speech_engines::qwen::CODEC));
        touch(&qwen.join(speech_engines::qwen::STRESS_LORA));

        let models = super::models(root.path());
        assert_eq!(models.len(), 2, "{:?}", models.iter().map(|m| &m.id).collect::<Vec<_>>());
        for id in [speech_engines::qwen::ENGINE, speech_engines::qwen::ENGINE_STRESS] {
            let model = models.iter().find(|m| m.id == id).expect(id);
            assert_eq!(model.family, "qwen3_tts");
            assert!(model.load_options.is_empty());
            assert!(model.default_request_options.is_empty());
            assert_eq!(model.session_options.len(), if id == speech_engines::qwen::ENGINE_STRESS { 4 } else { 2 });
            assert_eq!(model.session_options["qwen3_tts.perf_mode"], serde_json::json!("cuda_perf"));
            assert_eq!(model.session_options["qwen3_tts.voice_prompt_cache_slots"], serde_json::json!("64"));
        }
        let stress = models.iter().find(|m| m.id == speech_engines::qwen::ENGINE_STRESS).unwrap();
        assert!(stress.session_options.contains_key("qwen3_tts.lora"));
        assert_eq!(stress.session_options["qwen3_tts.lora_scale"], serde_json::json!("2"));
        let plain = models.iter().find(|m| m.id == speech_engines::qwen::ENGINE).unwrap();
        assert!(!plain.session_options.contains_key("qwen3_tts.lora"));

        std::fs::write(root.path().join("active.json"), r#"{"qwen_tts_quant":"Q8_0"}"#).unwrap();
        touch(&qwen.join("qwen-talker-1.7b-base-Q8_0.gguf"));
        let chosen = super::models(root.path());
        let q8 = chosen.iter().find(|m| m.id == speech_engines::qwen::ENGINE).unwrap();
        assert!(q8.path.ends_with("qwen-talker-1.7b-base-Q8_0.gguf"), "the chosen quantisation: {}", q8.path.display());
    }

    #[test]
    fn a_graph_ggml_cannot_place_reads_as_out_of_memory() {
        assert!(out_of_memory("audiocpp_server answered 500 (internal): failed to allocate Higgs TTS AR prefill graph"));
        assert!(out_of_memory("cudaMalloc(1048576): CUDA error 2 (out of memory)"));
        assert!(!out_of_memory("audiocpp_server sent nothing for 120 s"));
    }

    /// A phrase dropped with pieces already given is asked again from the start once its consumer is rewound; only a
    /// phrase a live player has heard the prefix of is given up, a second take sounding over what was played.
    #[test]
    fn a_dropped_phrase_is_asked_again_unless_a_live_player_already_has_its_prefix() {
        assert!(matches!(super::after_drop(0, false), super::AfterDrop::Again), "nothing of it reached a consumer");
        assert!(matches!(super::after_drop(0, true), super::AfterDrop::Again), "nothing of it reached the live player either");
        assert!(matches!(super::after_drop(1_024, false), super::AfterDrop::Again), "a render's player is rewound and hears the phrase once");
        assert!(matches!(super::after_drop(1_024, true), super::AfterDrop::Stop), "the live player already has that prefix");
    }

    #[test]
    fn a_second_waiter_waits_for_the_unload_the_first_one_is_joining() {
        let deadline = Duration::from_secs(5);
        let pending = super::PendingUnloads::default();
        let cuda = pending.pool(Build::Cuda12.backend());
        let (release, released) = channel();
        let first = cuda.start(move || released.recv_timeout(deadline).unwrap(), |work| {
            assert!(!cuda.is_idle(), "registration must precede spawn");
            std::thread::Builder::new().spawn(work)
        }).unwrap();
        let (done, results) = channel();
        for backend in [Build::Cuda13.backend(), Backend::Vulkan] {
            let pool = pending.pool(backend).clone();
            let done = done.clone();
            let (ready, waiting) = channel();
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let entered = AtomicBool::new(false);
                let result = pool.wait(|| {
                    if !entered.swap(true, Ordering::SeqCst) {
                        ready.send(()).unwrap();
                    }
                    assert!(started.elapsed() < deadline);
                    Ok(())
                });
                done.send(result).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
        }
        let pause = Duration::from_millis(150);
        assert_eq!(results.recv_timeout(pause), Err(RecvTimeoutError::Timeout));
        let late = pending.pool(Backend::Vulkan).register();
        release.send(()).unwrap();
        first.join().unwrap();
        assert_eq!(results.recv_timeout(pause), Err(RecvTimeoutError::Timeout));
        drop(late);
        assert_eq!(results.recv_timeout(deadline).unwrap(), Ok(()));
        assert_eq!(results.recv_timeout(deadline).unwrap(), Ok(()));
        assert!(cuda.is_idle());
    }

    #[test]
    fn failed_spawn_and_panicking_unload_release_only_their_registrations() {
        let pending = super::PendingUnloads::default();
        let pool = pending.pool(Backend::Cpu);
        let other = pool.register();
        let failed = pool.start(|| panic!("unexpected worker"), |_| Err(std::io::Error::other("spawn refused")));
        assert_eq!(failed.unwrap_err().to_string(), "spawn refused");
        assert!(!pool.is_idle());
        let worker = pool.start(|| panic!("unload failed"), |work| std::thread::Builder::new().spawn(work)).unwrap();
        let panic = worker.join().unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"unload failed"));
        assert!(!pool.is_idle());
        drop(other);
        assert!(pool.is_idle());
    }

    /// The frame counts of Higgs's codec encoders (audio.cpp `higgs_audio_tts/codec.cpp`) for a reference of `n` samples
    /// at 24 kHz, as the server resamples it to 16 kHz for the semantic one: a length `ref_for_higgs` gives agrees; a
    /// reference under a second, as it is cut, mostly does not.
    #[test]
    fn a_reference_of_whole_hops_gives_both_encoders_the_same_frames() {
        let conv = |len: i64, k: i64, s: i64, p: i64| (len + 2 * p - k) / s + 1;
        let semantic = |n16: i64| {
            let mut f = n16 + 2 * 160;
            for (k, s) in [(10, 5), (3, 2), (3, 2), (3, 2), (3, 2), (2, 2), (2, 2)] {
                f = conv(f, k, s, 0);
            }
            (f + 1) / 2
        };
        let acoustic = |n24: i64| {
            let mut f = conv(n24, 7, 1, 3);
            for r in [8, 5, 4, 2, 3] {
                f = conv(f, 2 * r, r, (r + 1) / 2);
            }
            conv(f, 3, 1, 1)
        };
        // the server's check: the acoustic count, or that of the input padded by half a hop each side, is the semantic one
        let agrees = |n24: i64, n16: i64| {
            let n24 = n24.max(24_000);
            acoustic(n24) == semantic(n16) || acoustic(n24 + 960) == semantic(n16)
        };
        for secs in [0.3, 1.0, 2.37, 5.5, 9.99, 12.0, 29.7] {
            let n = crate::audio::media::higgs_ref_samples(secs) as i64;
            assert!(n % 960 == 0 && n >= 24_000);
            assert!(agrees(n, n * 2 / 3), "{secs} s: {n} samples, acoustic {} semantic {}", acoustic(n), semantic(n * 2 / 3));
        }
        // a reference under a second, as it is cut: the codec pads only its acoustic side to a second, and refuses it
        let at = |n: i64, to: i64| (n * to + 22_050) / 44_100;
        let refused = (8_820..44_100).filter(|n| !agrees(at(*n, 24_000), at(*n, 16_000))).count();
        assert!(refused > 30_000, "most references under a second are refused as they are: {refused}");
    }

    /// Higgs on a real server, before and after: `HIGGS_ROOT` — a studio root with the server under `tools` and Higgs
    /// under `models`, `HIGGS_REF` — a voice recording. A reference of 0.6 s at 44.1 kHz given as it is cut, and given as
    /// `speak` prepares it; a server killed before a phrase, then asked through `speak`; a phrase cancelled as it goes.
    #[test]
    #[ignore = "needs the audio.cpp server, Higgs and a card"]
    fn higgs_on_a_real_server_before_and_after() {
        use std::sync::atomic::Ordering;
        // a test process has no job object of the studio: the servers it starts outlive it unless stopped here
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _servers = StopServers;
        let root = std::path::PathBuf::from(std::env::var("HIGGS_ROOT").expect("HIGGS_ROOT"));
        let voice = std::path::PathBuf::from(std::env::var("HIGGS_REF").expect("HIGGS_REF"));
        let work = tempfile::tempdir_in(&root).unwrap();
        let short = work.path().join("short.wav");
        let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-ss", "1", "-t", "0.6", "-i"]).arg(&voice).args(["-ac", "1", "-ar", "44100", "-c:a", "pcm_s16le"]).arg(&short).status().unwrap();
        assert!(ok.success());
        let higgs = super::Higgs::load(&root, &root.join("models")).unwrap();
        let text = "Проверка голоса на коротком образце.";
        let opts = || serde_json::json!({ "seed": 7, "temperature": 0.7 }).as_object().unwrap().clone();
        let req = super::SpeechRequest {
            model: super::HIGGS.to_string(),
            input: text.to_string(),
            voice_ref: Some(super::VoiceRef::Path(short.clone())),
            reference_text: None,
            language: None,
            options: opts(),
            stall: super::SPEECH_STALL,
        };
        let raw = higgs.server().speech_stream(&req, &std::sync::atomic::AtomicBool::new(false), &mut |_| super::Flow::Continue);
        eprintln!("before: the 0.6 s reference as it is cut: {:?}", raw.as_ref().map(|d| d.samples).map_err(|e| e.to_string()));
        let started = std::time::Instant::now();
        let prepared = higgs.speak(text, Some(&short), None, opts(), &mut |_| {}, false, &|| {});
        eprintln!("after: the same reference prepared: {:?} in {:.1} s", prepared.as_ref().map(Vec::len), started.elapsed().as_secs_f64());
        let pid = higgs.server().pid();
        higgs.server().kill();
        let started = std::time::Instant::now();
        let again = higgs.speak(text, None, None, opts(), &mut |_| {}, false, &|| {});
        eprintln!("server {pid} killed before a phrase: {:?} in {:.1} s, server now {}", again.as_ref().map(Vec::len), started.elapsed().as_secs_f64(), higgs.server().pid());
        let started = std::time::Instant::now();
        let mut pieces = 0;
        let cancelled = higgs.speak(&"Длинная фраза для отмены посреди синтеза. ".repeat(6), None, None, opts(), &mut |_| {
            pieces += 1;
            if pieces == 3 {
                higgs.cancel.store(true, Ordering::SeqCst);
            }
        }, false, &|| {});
        eprintln!("cancelled at the third piece: {:?} after {:.1} s", cancelled.as_ref().map(Vec::len), started.elapsed().as_secs_f64());
        assert!(prepared.is_ok() && again.is_ok());
    }

    /// A reference prepared for Higgs is kept in the studio's cache, by the source's path, size and time: nothing new
    /// appears beside the source (a voice library stays the same set of voices), and a changed source is prepared anew.
    #[test]
    fn a_reference_for_higgs_is_kept_in_the_cache_not_beside_its_source() {
        let root = tempfile::tempdir().unwrap();
        let voices = root.path().join("voices");
        std::fs::create_dir_all(&voices).unwrap();
        let tone: Vec<f32> = (0..44_100 * 2).map(|i| 0.2 * (i as f32 * 0.03).sin()).collect();
        crate::audio::wavio::write_mono_f32(&voices.join("Анна.wav"), &tone, 44_100).unwrap();
        let before: Vec<String> = crate::voices::list(&voices).0.into_iter().map(|v| v.name).collect();
        let cache = super::reference_cache(root.path());
        let first = super::prepared_reference(&cache, &voices.join("Анна.wav")).unwrap();
        assert!(first.starts_with(&cache));
        assert_eq!(super::prepared_reference(&cache, &voices.join("Анна.wav")).unwrap(), first, "kept, not made again");
        assert_eq!(std::fs::read_dir(&voices).unwrap().count(), 1, "nothing beside the voice");
        assert_eq!(crate::voices::list(&voices).0.into_iter().map(|v| v.name).collect::<Vec<_>>(), before);
        let (x, sr) = crate::audio::wavio::read_mono_f32(&first).unwrap();
        assert_eq!(sr, 24_000);
        assert_eq!(x.len() as u64 % crate::audio::media::HIGGS_HOP, 0);
        super::prune_higgs_cache(&cache, std::time::Duration::from_secs(3600));
        assert!(first.is_file(), "a reference made lately stays");
        super::prune_higgs_cache(&cache, std::time::Duration::ZERO);
        assert!(!first.is_file(), "one made longer ago than the cache keeps leaves it");
        assert!(super::prepared_reference(&cache, &voices.join("Анна.wav")).unwrap().is_file(), "and is made again when asked for");
    }


    /// A speaker recorded far below speech level gives Higgs a reference raised to it (Higgs speaks at its reference's
    /// level, and a take of −43 dB was refused as silence on every attempt); a reference at speech level stays as it is.
    #[test]
    fn a_quiet_reference_is_raised_to_speech_level_and_a_normal_one_is_kept() {
        let rms = |x: &[f32]| (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() as f32;
        let mut quiet: Vec<f32> = (0..24_000).map(|i| 0.01 * (i as f32 * 0.05).sin()).collect();
        super::raise_quiet_reference(&mut quiet);
        assert!((rms(&quiet) - super::REF_LEVEL_RMS).abs() < 1e-3, "{}", rms(&quiet));
        let normal: Vec<f32> = (0..24_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let mut kept = normal.clone();
        super::raise_quiet_reference(&mut kept);
        assert_eq!(kept, normal);
        let mut spiky = vec![0.001f32; 24_000];
        spiky[100] = 0.5;
        super::raise_quiet_reference(&mut spiky);
        assert!(spiky.iter().all(|v| v.abs() <= 0.99), "peaks stay under full scale");
    }

    /// A quiet voice in the library reaches Higgs at speech level through the cache, and nothing is left beside the
    /// prepared reference.
    #[test]
    fn a_quiet_voice_reaches_higgs_at_speech_level() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("тихий.wav");
        let tone: Vec<f32> = (0..44_100 * 2).map(|i| 0.01 * (i as f32 * 0.03).sin()).collect();
        crate::audio::wavio::write_mono_f32(&src, &tone, 44_100).unwrap();
        let cache = super::reference_cache(root.path());
        let made = super::prepared_reference(&cache, &src).unwrap();
        let (x, sr) = crate::audio::wavio::read_mono_f32(&made).unwrap();
        assert_eq!(sr, 24_000);
        let rms = (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() as f32;
        assert!(rms > 0.05, "raised: {rms}");
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "only the reference is kept");
    }

    /// How long one Smart Turn decision takes on the server of the voicing build (`SMART_ROOT` — a studio root with the
    /// server and `models/smart-turn`, its active.json choosing `tts_backend`), over 8 s windows of `SMART_WAV` every 4 s:
    /// the median and the slowest, after the first call that loads the model.
    #[test]
    #[ignore = "needs the audio.cpp server and Smart Turn"]
    fn smart_turn_decision_time() {
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _servers = StopServers;
        let root = std::path::PathBuf::from(std::env::var("SMART_ROOT").expect("SMART_ROOT"));
        let wav = std::path::PathBuf::from(std::env::var("SMART_WAV").expect("SMART_WAV"));
        let models = root.join("models");
        let work = tempfile::tempdir_in(&root).unwrap();
        let x16 = work.path().join("all.wav");
        crate::audio::media::to_16k_mono(&wav, &x16).unwrap();
        let (x, _) = crate::audio::wavio::read_mono_f32(&x16).unwrap();
        let mut ms = Vec::new();
        let mut finished = 0;
        for (k, end) in (8 * 16_000..x.len()).step_by(4 * 16_000).take(25).enumerate() {
            let clip = &x[end - 8 * 16_000..end];
            let started = std::time::Instant::now();
            let (done, _) = super::turn_finished(&root, &models, clip, 0.5, &std::sync::atomic::AtomicBool::new(false), None).unwrap();
            if k > 0 {
                ms.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            finished += done as usize;
        }
        ms.sort_by(f64::total_cmp);
        let backend = super::build_for(crate::engines::models::server_choice(&models, "tts_backend")).unwrap();
        eprintln!("Smart Turn on {backend:?}: {} decisions, median {:.0} ms, slowest {:.0} ms; {finished} heard finished", ms.len(), ms[ms.len() / 2], ms[ms.len() - 1]);
    }

    #[test]
    fn voxcpm_model_entry_is_offline_48k_with_empty_load_options() {
        let root = tempfile::tempdir().unwrap();
        let path = speech_engines::voxcpm::gguf(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"GGUFmodel").unwrap();

        let config = super::config(root.path(), root.path(), Build::Cpu);
        let entries: Vec<_> = config.models.iter().filter(|model| model.id == super::VOXCPM2).collect();
        assert_eq!(entries.len(), 1);
        let entry = entries[0];
        assert_eq!(entry.id, speech_engines::voxcpm::ENGINE);
        assert_eq!(entry.family, "voxcpm2");
        assert_eq!(entry.path, path);
        assert_eq!(entry.task, "tts");
        assert_eq!(entry.mode, acpp_server::Mode::Offline);
        assert_eq!(entry.output_rate, Some(48_000));
        assert!(entry.load_options.is_empty());
        assert!(entry.session_options.is_empty());
        assert!(entry.default_request_options.is_empty());
        assert_eq!(entry.busy_timeout_ms, None);

        std::fs::remove_file(&path).unwrap();
        assert!(super::models(root.path()).iter().all(|model| model.id != super::VOXCPM2));
    }

    #[test]
    fn voxcpm_missing_in_window_does_not_block_other_engines() {
        let root = tempfile::tempdir().unwrap();
        let higgs = root.path().join("higgs-q8_0").join("q8_0.gguf");
        std::fs::create_dir_all(higgs.parent().unwrap()).unwrap();
        std::fs::write(&higgs, b"GGUFmodel").unwrap();

        let engines = crate::engines::for_window(root.path());
        let vox = engines.iter().find(|engine| engine.id == speech_engines::voxcpm::ENGINE).unwrap();
        let missing = t!("render-voxcpm-missing");
        assert_eq!(vox.unavailable.as_deref(), Some(missing.as_str()));
        let higgs = engines.iter().find(|engine| engine.id == "higgs").unwrap();
        assert!(higgs.unavailable.is_none(), "{:?}", higgs.unavailable);
    }
}
