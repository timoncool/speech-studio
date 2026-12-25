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
use std::sync::Arc;
use std::time::Duration;

pub use speech_engines::acpp::*;

/// VoxCPM2 is a fork-specific audio.cpp model with LoRA session options.
pub const VOXCPM2: &str = "voxcpm2";

/// How long a start may take before the server answers `/health` (it loads no model at start).
const READY_WITHIN: Duration = Duration::from_secs(60);
/// The longest wait for the next piece of a phrase; the first one also waits for Higgs to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);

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
pub fn higgs_gguf(models_root: &Path) -> Result<PathBuf, String> {
    crate::engines::models::higgs_source(models_root).map(|(file, _)| file)
}

/// Whether the speech in `piece` (16 kHz mono, the phrase's last seconds up to its end) sounds like a finished turn, by
/// Smart Turn v3.2 on the server the voicing engines use (the same build, no second copy for a 32 MB model): the
/// model's probability, finished when it is over `threshold`. The audio goes inline as Base64 WAV, no file on disk.
pub fn turn_finished(repo_root: &Path, models_root: &Path, piece: &[f32], threshold: f64, stop: &AtomicBool, live_backend: Option<Backend>) -> Result<(bool, f64), String> {
    let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
    let alone = turn_gate(build.backend(), live_backend, stop)?;
    let server = server_under_gate(repo_root, models_root, build, SMART_TURN, &alone)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(crate::audio::wavio::encode_wav(piece, 16_000, 1));
    let answer = server
        .run_task(SMART_TURN, serde_json::json!({ "audio_base64": encoded, "options": { "threshold": threshold.to_string() } }), stop)
        .map_err(|e| localize(&e))?;
    let data = answer.get("custom_schema_output").or_else(|| answer.get("result").and_then(|r| r.get("custom_schema_output"))).and_then(|o| o.get("data"));
    let p = data.and_then(|d| d.get("probability")).and_then(Value::as_f64).ok_or_else(|| format!("Smart Turn answered without a probability: {answer}"))?;
    Ok((p > threshold, p))
}

fn turn_gate(backend: Backend, live_backend: Option<Backend>, stop: &AtomicBool) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    // Live ASR holds the backend until this very decision ends the phrase.
    if live_backend == Some(backend) {
        return Err(t!("live-turn-backend-busy"));
    }
    one_at_a_time_or_cancel(backend_key(backend), stop)
}

/// Custom model changes must also invalidate the server's model configuration.
fn higgs_id(key: &str) -> String {
    if key.starts_with("custom-") { format!("{HIGGS}-{key}") } else { HIGGS.to_string() }
}

fn models(models_root: &Path) -> Vec<ModelEntry> {
    let higgs = crate::engines::models::higgs_source(models_root).ok();
    let diar = diar_onnx(models_root);
    let mut models = speech_engines::acpp::server_models(
        models_root,
        higgs.as_ref().map(|(path, _)| path.as_path()).filter(|p| p.is_file()),
        diar.is_file().then_some(diar.as_path()),
    );
    if let (Some((_, key)), Some(entry)) = (higgs, models.iter_mut().find(|entry| entry.id == HIGGS)) {
        entry.id = higgs_id(&key);
    }
    if crate::engines::voxcpm::installed(models_root) {
        let mut session = Map::new();
        if let Some((lora, scale)) = crate::engines::models::voxcpm_lora(models_root) {
            session.insert("voxcpm2.lora".into(), serde_json::json!(lora.display().to_string()));
            session.insert("voxcpm2.lora_scale".into(), serde_json::json!(scale));
        }
        models.push(ModelEntry {
            id: VOXCPM2.to_string(),
            family: "voxcpm2".into(),
            path: crate::engines::voxcpm::gguf(models_root),
            task: "tts".into(),
            mode: acpp_server::Mode::Offline,
            load_options: Map::new(),
            session_options: session,
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: Some(48_000),
        });
    }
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
pub(crate) fn server_or_cancel(repo_root: &Path, models_root: &Path, build: Build, model: &str, stop: Option<&AtomicBool>) -> Result<Arc<Server>, String> {
    let key = backend_key(build.backend());
    let alone = match stop {
        Some(stop) => one_at_a_time_or_cancel(key, stop)?,
        None => one_at_a_time(key),
    };
    server_under_gate(repo_root, models_root, build, model, &alone)
}

// SERVERS.get kills a process with an obsolete config even while a client owns its Arc.
// Reconfiguration must share the request gate with every model on that backend.
pub(crate) fn server_under_gate(repo_root: &Path, models_root: &Path, build: Build, model: &str, _held: &std::sync::MutexGuard<'_, ()>) -> Result<Arc<Server>, String> {
    let config = config(repo_root, models_root, build);
    start_configured_server(repo_root, build, model, config)
}

fn start_configured_server(repo_root: &Path, build: Build, model: &str, config: ServerConfig) -> Result<Arc<Server>, String> {
    check_executable(repo_root, build, &config.exe)?;
    if !config.models.iter().any(|m| m.id == model) {
        return Err(t!("acpp-no-model", model = model.to_string()));
    }
    let server = acpp_server::SERVERS.get(&config, READY_WITHIN, &|_| {}).map_err(|e| localize(&e))?;
    tracing::info!("audiocpp_server {} ({build:?}) carries {:?}", server.pid(), config.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
    Ok(server)
}

/// A voicing model keeps its own entry when another audio.cpp client replaces the process.
pub(crate) struct TtsClient {
    connection: Arc<TtsConnection>,
    rate: u32,
}

pub(crate) struct TtsConnection {
    repo_root: PathBuf,
    models_root: PathBuf,
    build: Build,
    model: ModelEntry,
    server: std::sync::Mutex<Arc<Server>>,
}

fn check_model_entry(actual: Option<&ModelEntry>, expected: &ModelEntry) -> Result<(), String> {
    if actual == Some(expected) {
        Ok(())
    } else {
        Err(t!("acpp-error", error = format!("model configuration changed ({})", expected.id)))
    }
}

impl TtsClient {
    pub(crate) fn open<T>(
        repo_root: &Path, models_root: &Path, build: Build, id: &str, path: Option<&Path>,
        probe: impl FnOnce(&Server) -> Result<T, String>,
    ) -> Result<(Self, T), String> {
        Self::open_checked(repo_root, models_root, build, id, path, |_| Ok(()), probe)
    }

    pub(crate) fn open_checked<T>(
        repo_root: &Path, models_root: &Path, build: Build, id: &str, path: Option<&Path>,
        check: impl FnOnce(&ModelEntry) -> Result<(), String>,
        probe: impl FnOnce(&Server) -> Result<T, String>,
    ) -> Result<(Self, T), String> {
        let key = backend_key(build.backend());
        let _held = match crate::jobs::current() {
            Some(job) => one_at_a_time_or_cancel(key, job.cancellation_flag())?,
            None => one_at_a_time(key),
        };
        let config = config(repo_root, models_root, build);
        let model = config.models.iter().find(|entry| entry.id == id)
            .ok_or_else(|| t!("acpp-no-model", model = id.to_string()))?;
        if path.is_some_and(|path| model.path.as_path() != path) {
            return Err(t!("acpp-error", error = format!("model path changed ({id})")));
        }
        check(model)?;
        let model = model.clone();
        let server = start_configured_server(repo_root, build, id, config)?;
        let rate = server.speech_rate(id).map_err(|e| localize(&e))?;
        let probed = probe(&server)?;
        let connection = Arc::new(TtsConnection {
            repo_root: repo_root.to_path_buf(),
            models_root: models_root.to_path_buf(),
            build,
            model,
            server: std::sync::Mutex::new(server),
        });
        Ok((Self { connection, rate }, probed))
    }

    pub(crate) fn connection(&self) -> &Arc<TtsConnection> {
        &self.connection
    }

    pub(crate) fn rate(&self) -> u32 {
        self.rate
    }
}

impl TtsConnection {
    pub(crate) fn backend(&self) -> Backend {
        self.build.backend()
    }

    pub(crate) fn id(&self) -> &str {
        &self.model.id
    }

    fn bound(&self) -> Arc<Server> {
        self.server.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn under_gate(&self, _held: &std::sync::MutexGuard<'_, ()>) -> Result<Arc<Server>, String> {
        let old = self.bound();
        if old.alive() {
            return Ok(old);
        }
        let config = config(&self.repo_root, &self.models_root, self.build);
        check_model_entry(config.models.iter().find(|entry| entry.id == self.id()), &self.model)?;
        let fresh = start_configured_server(&self.repo_root, self.build, self.id(), config)?;
        *self.server.lock().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
        Ok(fresh)
    }
}

impl Drop for TtsClient {
    fn drop(&mut self) {
        let connection = self.connection.clone();
        let id = connection.id().to_string();
        defer_unload_on(connection.backend(), move || connection.bound(), vec![id]);
    }
}

/// Drop an in-flight WAV request on cancellation before releasing the shared backend gate.
pub(super) fn request_wav(url: &str, body: &Value, timeout: Duration, cancel: &AtomicBool) -> Result<Vec<f32>, String> {
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let receive = async {
            let client = reqwest::Client::builder().no_proxy().timeout(timeout).redirect(reqwest::redirect::Policy::none())
                .build().map_err(|e| format!("HTTP client: {e}"))?;
            let mut answer = client.post(url).json(body).send().await.map_err(|e| format!("audiocpp_server speech: {e}"))?;
            let status = answer.status();
            if !status.is_success() {
                let message = answer.chunk().await.map_err(|e| e.to_string())?.unwrap_or_default();
                return Err(format!("audiocpp_server answered {status}: {}", String::from_utf8_lossy(&message[..message.len().min(300)])));
            }
            let mut remaining = 128 * 1024 * 1024usize;
            while let Some(chunk) = answer.chunk().await.map_err(|e| format!("audiocpp_server stream: {e}"))? {
                remaining = remaining.checked_sub(chunk.len()).ok_or("audio.cpp WAV exceeds 128 MiB")?;
                std::io::Write::write_all(&mut file, &chunk).map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        tokio::select! {
            biased;
            _ = async { while !cancel.load(Ordering::SeqCst) { tokio::time::sleep(Duration::from_millis(25)).await; } } => Err(crate::jobs::CANCELLED.to_owned()),
            result = receive => result,
        }
    })?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(file.path())?;
    if cancel.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
    Ok(samples)
}

fn check_executable(repo_root: &Path, build: Build, executable: &Path) -> Result<(), String> {
    if !executable.is_file() {
        return Err(t!("acpp-no-server", path = executable.display().to_string()));
    }
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        let missing = missing_libraries(repo_root, build);
        if !missing.is_empty() {
            return Err(t!("acpp-no-libraries", files = missing.join(", ")));
        }
    }
    Ok(())
}

/// Starts a short-lived audio.cpp server for an audio-tool model, using the same executable and runtime checks as TTS.
pub(crate) fn start_audio_tool(repo_root: &Path, build: Build, model: ModelEntry) -> Result<Server, String> {
    let executable = exe(repo_root, build);
    check_executable(repo_root, build, &executable)?;
    let config = ServerConfig {
        exe: executable,
        backend: build.backend(),
        device: 0,
        threads: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8).min(16),
        data_dir: repo_root.join("logs").join("audio-tools").join(build.folder()),
        models: vec![model],
        log: false,
    };
    Server::start(&config, READY_WITHIN, &|_| {}).map_err(|e| localize(&e))
}

/// The loopback endpoint of the server under its backend gate.
pub(crate) fn loopback_base(server: &Server) -> Result<String, String> {
    let path = server.config().config_path();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let config: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let port = config.get("port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).filter(|port| *port != 0)
        .ok_or_else(|| format!("{}: missing or invalid port", path.display()))?;
    Ok(format!("http://127.0.0.1:{port}"))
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
        if !server.alive() {
            continue;
        }
        if let Err(e) = server.unload(&present) {
            tracing::error!("[ERROR] audiocpp_server {} did not unload {present:?}: {e}", server.pid());
        }
    }
}

/// Which memory a deferred unload frees: the processor's (a CPU server) or the card's (any GPU server).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UnloadClass {
    Cpu,
    Gpu,
}

pub(crate) fn unload_class(backend: Backend) -> UnloadClass {
    match backend {
        Backend::Cpu => UnloadClass::Cpu,
        _ => UnloadClass::Gpu,
    }
}

const WAIT_POLL: Duration = Duration::from_millis(10);

struct PendingUnload {
    class: UnloadClass,
    handle: std::thread::JoinHandle<()>,
}

/// Tracked unloads are joined before another model allocates the same class of memory.
#[derive(Default)]
pub(crate) struct PendingUnloads {
    queue: std::sync::Mutex<Vec<PendingUnload>>,
    joining: std::sync::Mutex<std::collections::HashMap<UnloadClass, &'static std::sync::Mutex<()>>>,
    failures: std::sync::Mutex<Vec<(UnloadClass, String)>>,
}

impl PendingUnloads {
    pub(crate) fn enqueue(&self, class: UnloadClass, handle: std::thread::JoinHandle<()>) {
        self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(PendingUnload { class, handle });
    }

    pub(crate) fn failed(&self, class: UnloadClass, why: String) {
        self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((class, why));
    }

    fn join_slot(&self, class: UnloadClass) -> &'static std::sync::Mutex<()> {
        let mut slots = self.joining.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.entry(class).or_insert_with(|| Box::leak(Box::new(std::sync::Mutex::new(()))))
    }

    pub(crate) fn wait(&self, class: UnloadClass, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let failure = {
            let mut failures = self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *failures).into_iter().partition(|(c, _)| *c == class);
            *failures = others;
            (!mine.is_empty()).then(|| mine.into_iter().map(|(_, why)| why).collect::<Vec<_>>().join("; "))
        };
        if let Some(why) = failure {
            return Err(why);
        }
        let joining = self.join_slot(class);
        let _joining = loop {
            if cancelled() {
                return Err(crate::jobs::CANCELLED.to_string());
            }
            match joining.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(WAIT_POLL),
            }
        };
        let mut handles = {
            let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *queue).into_iter().partition(|pending| pending.class == class);
            *queue = others;
            mine
        };
        while !handles.is_empty() {
            if cancelled() {
                for pending in handles.drain(..) {
                    self.enqueue(pending.class, pending.handle);
                }
                return Err(crate::jobs::CANCELLED.to_string());
            }
            if !handles[0].handle.is_finished() {
                std::thread::sleep(WAIT_POLL);
                continue;
            }
            let done = handles.remove(0);
            let _ = done.handle.join();
        }
        Ok(())
    }
}

static PENDING_UNLOADS: std::sync::OnceLock<PendingUnloads> = std::sync::OnceLock::new();

fn pending_unloads() -> &'static PendingUnloads {
    PENDING_UNLOADS.get_or_init(PendingUnloads::default)
}

/// The same for one model: a recogniser let go on a Live stop knows only the id it was loaded with.
pub(crate) fn defer_unload_one(server: Arc<Server>, id: &'static str) {
    defer_unload_on(server.config().backend, move || server, vec![id.to_string()]);
}

fn defer_unload_on(backend: Backend, current: impl FnOnce() -> Arc<Server> + Send + 'static, ids: Vec<String>) {
    let class = unload_class(backend);
    match std::thread::Builder::new().name("acpp-unload".into()).spawn(move || {
        let _one = one_at_a_time(backend_key(backend));
        let server = current();
        if !server.alive() {
            return;
        }
        if let Err(e) = server.unload(&ids.iter().map(String::as_str).collect::<Vec<_>>()) {
            tracing::error!("[ERROR] audiocpp_server {} did not unload {ids:?}: {e}", server.pid());
        }
    }) {
        Ok(handle) => pending_unloads().enqueue(class, handle),
        Err(e) => {
            let why = t!("acpp-unload-not-started", error = e.to_string());
            tracing::error!("[ERROR] {why}");
            pending_unloads().failed(class, why);
        }
    }
}

pub(crate) fn wait_pending_unloads(class: UnloadClass) -> Result<(), String> {
    pending_unloads().wait(class, &crate::jobs::cancelled)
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

/// Higgs Audio v3 on the server; dropping it frees its memory there.
pub struct Higgs {
    client: TtsClient,
    model_key: String,
    cancel: AtomicBool,
    repo_root: PathBuf,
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

/// Retries a phrase dropped by audio.cpp. A render can rewind pieces already queued; a live player cannot safely hear
/// the same prefix again, so it gives up once any samples reached it.
pub(crate) fn stream_phrase(
    mut ask: impl FnMut(&mut dyn FnMut(&[f32])) -> Result<(), String>,
    mut again: impl FnMut() -> Result<(), String>,
    mut alive: impl FnMut() -> Result<(), String>,
    aloud: bool,
    rewind: &dyn Fn(),
) -> Result<Vec<f32>, String> {
    const ATTEMPTS: usize = 3;
    let mut all = Vec::new();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let dropped = match ask(&mut |piece| all.extend_from_slice(piece)) {
            Ok(()) => return Ok(all),
            Err(error) => error,
        };
        if dropped == crate::jobs::CANCELLED {
            return Err(dropped);
        }
        let heard = all.len();
        match after_drop(heard, aloud) {
            AfterDrop::Stop => return Err(dropped),
            AfterDrop::Again if heard == 0 => {
                tracing::warn!("audiocpp_server dropped the phrase before its first piece ({dropped}); attempt {attempt} of {ATTEMPTS}");
            }
            AfterDrop::Again => {
                tracing::warn!("audiocpp_server dropped the phrase after {heard} samples ({dropped}); attempt {attempt} of {ATTEMPTS} from the start");
                all.clear();
                rewind();
            }
        }
        match alive() {
            Err(died) if attempt >= ATTEMPTS => return Err(died),
            Err(died) => {
                tracing::warn!("audiocpp_server ended ({died}); started again for another try");
                again()?;
            }
            Ok(()) if attempt >= ATTEMPTS => return Err(dropped),
            Ok(()) => {}
        }
    }
}

impl Higgs {
    /// On the build of the voicing device chosen in the settings (`tts_backend`, else `local_backend`; «auto» — see
    /// [`build_for`]).
    pub(crate) fn load(repo_root: &Path, models_root: &Path, (gguf, key): &(PathBuf, String)) -> Result<Higgs, String> {
        if !gguf.is_file() {
            return Err(t!("render-higgs-model-missing", path = gguf.display().to_string()));
        }
        let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        let id = higgs_id(key);
        let (client, ()) = TtsClient::open(repo_root, models_root, build, &id, Some(gguf), |_| Ok(()))?;
        prune_higgs_cache(&reference_cache(repo_root), HIGGS_CACHE_KEEPS);
        Ok(Higgs { client, model_key: key.clone(), cancel: AtomicBool::new(false), repo_root: repo_root.to_path_buf() })
    }

    #[cfg(test)]
    fn server(&self) -> Arc<Server> {
        self.client.connection().bound()
    }

    pub fn backend(&self) -> Backend {
        self.client.connection().backend()
    }

    pub fn sample_rate(&self) -> u32 {
        self.client.rate()
    }

    pub(crate) fn model_key(&self) -> &str {
        &self.model_key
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
        self.cancel.store(false, Ordering::SeqCst);
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        let speaking = one_at_a_time_or_cancel(backend_key(self.backend()), &self.cancel)?;
        let connection = self.client.connection();
        connection.under_gate(&speaking)?;
        let reference = reference.map(|r| prepared_reference(&reference_cache(&self.repo_root), r)).transpose()?;
        let req = SpeechRequest {
            model: connection.id().to_string(),
            input: text.to_string(),
            voice_ref: reference.map(VoiceRef::Path),
            reference_text: reference_text.filter(|t| !t.trim().is_empty()).map(str::to_string),
            language: None,
            options,
            stall: SPEECH_STALL,
        };
        let cancel = &self.cancel;
        let mut ask = |deliver: &mut dyn FnMut(&[f32])| {
            connection.bound().speech_stream(&req, cancel, &mut |d| {
                piece(d);
                deliver(d);
                Flow::Continue
            }).map(|_| ()).map_err(|e| localize(&e))
        };
        let mut again = || connection.under_gate(&speaking).map(|_| ());
        let mut alive = || connection.bound().check_alive().map_err(|e| localize(&e));
        stream_phrase(&mut ask, &mut again, &mut alive, aloud, rewind)
    }
}

#[cfg(test)]
mod tests {
    use super::{out_of_memory, VOXCPM2, UnloadClass};

    #[test]
    fn smart_turn_does_not_wait_for_its_own_live_asr_phrase() {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let cpu = super::Backend::Cpu;
        assert!(super::turn_gate(cpu, Some(cpu), &stop).is_err());
        assert!(super::turn_gate(cpu, Some(super::Backend::Cuda), &stop).is_ok());
    }

    #[test]
    fn registry_replacement_waits_for_any_stream_and_can_be_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let build = super::Build::Cpu;
        let stream = super::one_at_a_time(super::backend_key(build.backend()));
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let result = super::server_or_cancel(root.path(), root.path(), build, super::HIGGS, Some(&stop));
                tx.send(result.err()).unwrap();
            });
            assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err());
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let error = rx.recv_timeout(std::time::Duration::from_secs(10));
            drop(stream);
            assert_eq!(error.unwrap().as_deref(), Some(crate::jobs::CANCELLED));
        });
    }

    fn touch(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap();
    }

    #[test]
    fn cancel_closes_an_inflight_wav_request_without_waiting_for_the_reply() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/audio/speech", server.local_addr().unwrap());
        let cancel = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                server.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut client = loop {
                    match server.accept() {
                        Ok((stream, _)) => break stream,
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline =>
                            std::thread::sleep(std::time::Duration::from_millis(10)),
                        Err(err) => panic!("no WAV request: {err}"),
                    }
                };
                client.set_nonblocking(false).unwrap();
                client.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut buf = [0; 1024];
                assert!(client.read(&mut buf).unwrap() > 0);
                client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\nRIFF").unwrap();
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                loop {
                    match client.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                        Err(e) => panic!("request still running: {e}"),
                    }
                }
            });
            let result = super::request_wav(&url, &serde_json::json!({}), std::time::Duration::from_secs(10), &cancel);
            assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        });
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
            assert_eq!(model.session_options["qwen3_tts.perf_mode"], serde_json::json!("cuda_perf"));
            assert_eq!(model.session_options["qwen3_tts.voice_prompt_cache_slots"], serde_json::json!("64"));
        }
        let stress = models.iter().find(|m| m.id == speech_engines::qwen::ENGINE_STRESS).unwrap();
        assert!(stress.session_options.contains_key("qwen3_tts.lora"));
        let plain = models.iter().find(|m| m.id == speech_engines::qwen::ENGINE).unwrap();
        assert!(!plain.session_options.contains_key("qwen3_tts.lora"));

        std::fs::write(root.path().join("active.json"), r#"{"qwen_tts_quant":"Q8_0"}"#).unwrap();
        touch(&qwen.join("qwen-talker-1.7b-base-Q8_0.gguf"));
        let chosen = super::models(root.path());
        let q8 = chosen.iter().find(|m| m.id == speech_engines::qwen::ENGINE).unwrap();
        assert!(q8.path.ends_with("qwen-talker-1.7b-base-Q8_0.gguf"), "the chosen quantisation: {}", q8.path.display());
    }

    #[test]
    fn higgs_switches_between_download_and_merged_weights_without_a_session_adapter() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let base = root.join("higgs-q8_0/q8_0.gguf");
        touch(&base);
        let custom = root.join("custom");
        let merged = custom.join("merged-Demo.gguf");
        for name in ["config.json", "tokenizer.json", "merged-Demo.gguf"] {
            touch(&custom.join(name));
        }
        let entry = || super::models(root).into_iter().find(|m| m.id.starts_with(super::HIGGS));
        assert_eq!(entry().unwrap().path, base);
        crate::engines::models::set_selection(root, "higgs_model", custom.to_str().unwrap()).unwrap();
        let selected = entry().unwrap();
        assert_eq!(selected.path, merged);
        assert_ne!(selected.id, super::HIGGS);
        assert!(!selected.session_options.keys().any(|key| key.contains("lora")));
        std::fs::write(&merged, b"updated").unwrap();
        assert_ne!(entry().unwrap().id, selected.id);
        std::fs::remove_file(&merged).unwrap();
        assert!(entry().is_none());
        assert!(super::higgs_gguf(root).is_err());
        crate::engines::models::set_selection(root, "higgs_model", "none").unwrap();
        let restored = entry().unwrap();
        assert_eq!(restored.path, base);
        assert_eq!(restored.id, super::HIGGS);
        std::fs::write(root.join("active.json"), r#"{"higgs_model":42}"#).unwrap();
        assert!(super::higgs_gguf(root).is_err());
        assert!(entry().is_none());
    }

    #[test]
    fn a_cached_voice_keeps_its_own_model_entry_across_higgs_changes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let downloaded = root.join("higgs-q8_0/q8_0.gguf");
        touch(&downloaded);
        touch(&crate::engines::voxcpm::gguf(root));
        let initial = super::models(root);
        let higgs = initial.iter().find(|entry| entry.id == super::HIGGS).unwrap();
        let voice = initial.iter().find(|entry| entry.id == super::VOXCPM2).unwrap();

        let custom = root.join("custom");
        for file in ["config.json", "tokenizer.json", "merged-voice.gguf"] {
            touch(&custom.join(file));
        }
        crate::engines::models::set_selection(root, "higgs_model", custom.to_str().unwrap()).unwrap();
        let selected = super::models(root);
        assert!(super::check_model_entry(selected.iter().find(|entry| entry.id == voice.id), voice).is_ok());
        assert!(super::check_model_entry(selected.iter().find(|entry| entry.id == higgs.id), higgs).is_err());
        let mut changed = voice.clone();
        changed.session_options.insert("voxcpm2.lora_scale".into(), serde_json::json!(0.5));
        assert!(super::check_model_entry(Some(&changed), voice).is_err());
    }

    #[test]
    #[ignore = "requires CPU audio.cpp, SUPERTONIC_BASE and HIGGS_MERGED"]
    fn warmed_supertonic_speaks_after_the_higgs_catalog_replaces_the_server() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        let package = std::path::PathBuf::from(std::env::var_os("SUPERTONIC_BASE").expect("SUPERTONIC_BASE"));
        let merged = std::env::var("HIGGS_MERGED").expect("HIGGS_MERGED");
        let target = models.join(crate::engines::supertonic::DIR);
        for folder in ["onnx", "voice_styles"] {
            std::fs::create_dir_all(target.join(folder)).unwrap();
            for entry in std::fs::read_dir(package.join(folder)).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    std::fs::hard_link(entry.path(), target.join(folder).join(entry.file_name())).unwrap();
                }
            }
        }
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _stop = StopServers;
        crate::engines::models::set_selection(&models, "tts_backend", "cpu").unwrap();
        let voice = crate::engines::supertonic::Model::load(root.path(), &models).unwrap();
        let speak = || voice.speak("The voice is ready.", "en", "F1", 8, 1.0, 54).unwrap();
        let before = speak();
        let build = super::Build::Cpu;
        let server = super::server_or_cancel(root.path(), &models, build, super::SUPERTONIC, None).unwrap();
        crate::engines::models::set_selection(&models, "higgs_model", &merged).unwrap();
        let next = super::server_or_cancel(root.path(), &models, build, super::SUPERTONIC, None).unwrap();
        assert!(!server.alive());
        assert!(!std::sync::Arc::ptr_eq(&server, &next));
        let custom_prefix = format!("{}-custom-", super::HIGGS);
        assert!(next.config().models.iter().any(|entry| entry.id.starts_with(&custom_prefix)));
        let after = speak();
        for samples in [&before, &after] {
            assert!(samples.iter().all(|v| v.is_finite()) && samples.iter().any(|v| v.abs() > 0.001));
        }
        drop(voice);
        super::wait_pending_unloads(super::UnloadClass::Cpu).unwrap();
    }

    #[test]
    #[ignore = "requires audio.cpp, a downloaded Higgs package and its merged voice"]
    fn higgs_real_merged_voice_round_trip() {
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let root = tempfile::tempdir().unwrap();
        let _stop = StopServers;
        let models = root.path().join("models");
        let base = std::path::PathBuf::from(std::env::var_os("HIGGS_BASE").expect("HIGGS_BASE"));
        let merged = std::env::var("HIGGS_MERGED").expect("HIGGS_MERGED");
        let quant = std::env::var("HIGGS_QUANT").unwrap_or_else(|_| "q8_0".into());
        assert!(matches!(quant.as_str(), "q8_0" | "q6_k" | "q4_k_m"));
        let downloaded = models.join(format!("higgs-{quant}"));
        std::fs::create_dir_all(&downloaded).unwrap();
        let weights = format!("{quant}.gguf");
        for name in [weights.as_str(), "config.json", "tokenizer.json", "tokenizer_config.json", "chat_template.jinja", "higgs_audio_v2_tokenizer_config.json"] {
            std::fs::hard_link(base.join(name), downloaded.join(name)).unwrap();
        }
        let render = |folder: &str| {
            crate::engines::models::set_selection(&models, "higgs_model", folder).unwrap();
            let source = crate::engines::models::higgs_source(&models).unwrap();
            let voice = super::Higgs::load(root.path(), &models, &source).unwrap();
            let options = if quant == "q8_0" {
                serde_json::json!({"seed":123, "top_k":1})
            } else {
                serde_json::json!({"seed":7, "top_k":50, "max_tokens":500})
            };
            let options = options.as_object().unwrap().clone();
            let samples = voice.speak("Hello from Higgs Audio.", None, None, options, &mut |_| {}, false, &|| {}).unwrap();
            assert!(samples.iter().all(|v| v.is_finite()) && samples.iter().any(|v| v.abs() > 0.001));
            eprintln!("{}: {} samples at {} Hz", voice.client.connection().id(), samples.len(), voice.sample_rate());
            let backend = voice.backend();
            drop(voice);
            super::wait_pending_unloads(super::unload_class(backend)).unwrap();
            samples
        };
        assert_eq!(crate::engines::models::higgs_source(&models).unwrap().1, quant);
        let first = render("none");
        assert!(render(&merged) != first);
        assert!(render("none") == first);
    }

    #[test]
    fn voxcpm2_enters_the_server_configuration_with_the_selected_lora() {
        let root = tempfile::tempdir().unwrap();
        let model_path = crate::engines::voxcpm::gguf(root.path());
        touch(&model_path);
        let adapter = root.path().join("adapter");
        std::fs::create_dir_all(&adapter).unwrap();
        std::fs::write(adapter.join("lora_weights.safetensors"), b"weights").unwrap();
        std::fs::write(adapter.join("lora_config.json"), b"{}").unwrap();
        crate::engines::models::set_selection(root.path(), "voxcpm_lora", &adapter.display().to_string()).unwrap();
        crate::engines::models::set_selection(root.path(), "voxcpm_lora_scale", "0.75").unwrap();

        let models = super::models(root.path());
        let model = models.iter().find(|model| model.id == VOXCPM2).expect("VoxCPM2 is registered");
        assert_eq!(model.family, "voxcpm2");
        assert_eq!(model.path, model_path);
        assert_eq!(model.session_options["voxcpm2.lora"], serde_json::json!(adapter.display().to_string()));
        assert_eq!(model.session_options["voxcpm2.lora_scale"], serde_json::json!(0.75));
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

    /// Two callers of the load barrier: the second must not go on to load while the first still waits for a deferred
    /// unload to pass the gate, though the first has already drained the queue. And a model let go while that join is
    /// in progress still enqueues its unload.
    #[test]
    fn a_second_waiter_waits_for_the_unload_the_first_one_is_joining() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let pending = std::sync::Arc::new(super::PendingUnloads::default());
        let class = UnloadClass::Gpu;
        let (release, released) = mpsc::channel::<()>();
        pending.enqueue(class, std::thread::spawn(move || {
            released.recv().expect("the unload is released");
        }));

        let first = {
            let pending = pending.clone();
            std::thread::spawn(move || pending.wait(class, &|| false))
        };
        // The first caller has drained the queue, so it is joining the unload and waiting for the gate.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "the first waiter never drained the queue");
            let drained = pending.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty();
            if drained {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let (enqueued, now_in_queue) = mpsc::channel::<()>();
        let enqueuer = {
            let pending = pending.clone();
            std::thread::spawn(move || {
                pending.enqueue(class, std::thread::spawn(|| {}));
                let _ = enqueued.send(());
            })
        };
        now_in_queue.recv_timeout(Duration::from_secs(10)).expect("an enqueue waited for the join in progress");
        enqueuer.join().expect("the enqueuing thread panicked");

        let second = {
            let pending = pending.clone();
            std::thread::spawn(move || pending.wait(class, &|| false))
        };
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished(), "the second waiter went on while the first still joined the unload");
        release.send(()).expect("the unload ended before it was released");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !(first.is_finished() && second.is_finished()) {
            assert!(Instant::now() < deadline, "a waiter did not return after the unload ended");
            std::thread::sleep(Duration::from_millis(1));
        }
        first.join().expect("the first waiter panicked").expect("the first barrier failed");
        second.join().expect("the second waiter panicked").expect("the second barrier failed");
        assert!(pending.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty(), "the queue keeps a joined thread");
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
        let models = root.join("models");
        let source = crate::engines::models::higgs_source(&models).unwrap();
        let higgs = super::Higgs::load(&root, &models, &source).unwrap();
        let text = "Проверка голоса на коротком образце.";
        let opts = || serde_json::json!({ "seed": 7, "temperature": 0.7 }).as_object().unwrap().clone();
        let req = super::SpeechRequest {
            model: higgs.client.connection().id().to_string(),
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
}
