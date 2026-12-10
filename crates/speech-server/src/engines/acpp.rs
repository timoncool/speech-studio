//! The studio's audiocpp_server (audio.cpp, through Dub Studio's crate `acpp-server`: `SERVERS`, one process per
//! build): CrisperWhisper, Parakeet TDT v3 and Nemotron 3.5 recognition, Nemotron 3 Diarization, and Higgs Audio v3
//! and Supertonic 3 voicing, with the models on disk now. The same server and
//! layout as Dub Studio's, so a model of one program serves the other.

use crate::engines::hw::CudaBuild;
use acpp_server::asset::Build;
use acpp_server::{AcppError, Backend, Flow, ModelEntry, Server, ServerConfig, SpeechRequest, VoiceRef};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const CRISPERWHISPER: &str = "crisperwhisper";
pub const DIAR: &str = "nemotron-diar";
pub const HIGGS: &str = "higgs";
pub const NEMOTRON: &str = "nemotron";
pub const PARAKEET: &str = "parakeet-v3";
pub const SUPERTONIC: &str = "supertonic";
pub const AUDIO8: &str = "audio8";

/// The models of transcribe.cpp's catalogue the server runs, reading their GGUF in place: Parakeet TDT v3 and Nemotron
/// 3.5. Parakeet Ultra stays on transcribe.cpp: audio.cpp does not read its built-in VAD head.
pub const SERVER_ASR: [&str; 2] = [PARAKEET, NEMOTRON];

/// The CrisperWhisper folder under the models root (the Hugging Face repository as it is; audio.cpp reads the folder).
pub const CRISPERWHISPER_DIR: &str = "crisperwhisper2-turbo";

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

/// The build of the server a backend choice runs: `cpu`; `vulkan`; `gpu` (the card's CUDA build: 13, else 12.9); or
/// В«autoВ»: the card's CUDA build, else Vulkan on a card of another make, else the processor. An NVIDIA card runs Vulkan
/// only when it is chosen. An error when the card is chosen and it runs neither CUDA build.
pub fn build_for(choice: &str) -> Result<Build, String> {
    // a Mac with Apple silicon has one program, Metal and the processor in it, for every choice
    if let Some(mac) = Build::for_this_mac() {
        return Ok(mac);
    }
    let report = crate::engines::hw::gpu_report();
    let cuda = report.cuda_build.map(|b| match b {
        CudaBuild::Cuda13 => Build::Cuda13,
        CudaBuild::Cuda12 => Build::Cuda12,
    });
    match choice {
        "cpu" => Ok(Build::Cpu),
        "vulkan" => Ok(Build::Vulkan),
        "gpu" | "cuda" => cuda.ok_or_else(|| t!("acpp-no-cuda-build")),
        _ => Ok(cuda.unwrap_or_else(|| {
            let other_make = crate::engines::hw::display_adapter().is_some_and(|name| !name.to_ascii_lowercase().contains("nvidia"));
            if other_make { Build::Vulkan } else { Build::Cpu }
        })),
    }
}

/// The build В«autoВ» runs on this computer.
pub fn build() -> Build {
    build_for("auto").expect("auto always names a build")
}

/// The server program of a build: env SPEECH_STUDIO_AUDIOCPP_SERVER, else `tools/<build folder>` of the program.
pub fn exe(repo_root: &Path, build: Build) -> PathBuf {
    if let Some(p) = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER") {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
    repo_root.join("tools").join(build.folder()).join(name)
}

/// The component that downloads a build: `higgs-engine` is the build В«autoВ» runs here, the others are fetched when a
/// stage is set to them.
pub fn component(build: Build) -> &'static str {
    if build == crate::engines::acpp::build() {
        return "higgs-engine";
    }
    match build {
        Build::Cuda13 => "audiocpp-cuda13",
        Build::Cuda12 => "audiocpp-cuda12",
        Build::Vulkan => "audiocpp-vulkan",
        Build::Cpu => "audiocpp-cpu",
        Build::Metal => "audiocpp-metal",
    }
}

/// The CUDA runtime component a build needs, if any.
pub fn runtime_component(build: Build) -> Option<&'static str> {
    match build {
        Build::Cuda13 => Some("cuda-runtime"),
        Build::Cuda12 => Some("cuda12-runtime"),
        Build::Vulkan | Build::Cpu | Build::Metal => None,
    }
}

/// The CUDA libraries a CUDA build imports that are in none of the places they come to: beside the program, the CUDA
/// 13 runtime component (`models/higgs-engine`), the CUDA 12.9 one (`models/cuda12-runtime`).
pub fn missing_libraries(repo_root: &Path, build: Build) -> Vec<&'static str> {
    let beside = repo_root.join("tools").join(build.folder());
    let cuda13 = repo_root.join("models").join("higgs-engine");
    let cuda12 = repo_root.join("models").join("cuda12-runtime");
    acpp_server::asset::missing_libraries(build, &[&beside, &cuda13, &cuda12])
}

/// The CrisperWhisper folder: env SPEECH_STUDIO_CRISPERWHISPER (a copy kept elsewhere, read only), else
/// `<models>/crisperwhisper2-turbo`.
pub fn crisperwhisper_dir(models_root: &Path) -> PathBuf {
    std::env::var_os("SPEECH_STUDIO_CRISPERWHISPER").map(PathBuf::from).unwrap_or_else(|| models_root.join(CRISPERWHISPER_DIR))
}

/// Nemotron 3 Diarization, which the server reads as it is: env SPEECH_STUDIO_SORTFORMER, else
/// `<models>/nemotron-diar/nemotron3_diar_v3.onnx`.
pub fn diar_onnx(models_root: &Path) -> PathBuf {
    std::env::var_os("SPEECH_STUDIO_SORTFORMER")
        .map(PathBuf::from)
        .unwrap_or_else(|| models_root.join(dub_asr::DIAR_MODEL_DIR).join(dub_asr::DIAR_MODEL_FILE))
}

/// Whether CrisperWhisper is downloaded (the Hugging Face repository folder as it is).
pub fn crisperwhisper_installed(models_root: &Path) -> bool {
    crisperwhisper_dir(models_root).join("model.safetensors").is_file()
}

/// The Higgs GGUF of the quantization the settings pick.
pub fn higgs_gguf(models_root: &Path) -> PathBuf {
    let (dir, quant) = crate::engines::models::resolve_tts(models_root, &crate::engines::models::load_selection(models_root));
    dir.join(format!("{quant}.gguf"))
}

/// The model id of Smart Turn v3.2 on the server.
pub const SMART_TURN: &str = "smart-turn";

/// Smart Turn v3.2's GGUF (component `smart-turn`).
pub fn smart_turn_gguf(models_root: &Path) -> PathBuf {
    models_root.join("smart-turn").join("smart-turn-v3.2-f32.gguf")
}
/// Whether the speech in `wav` (16 kHz mono, the phrase's last seconds up to its end) sounds like a finished turn, by
/// Smart Turn v3.2 on the server the voicing engines use (the same build, no second copy for a 32 MB model): the
/// model's probability, finished when it is over `threshold`.
pub fn turn_finished(repo_root: &Path, models_root: &Path, wav: &Path, threshold: f64, stop: &AtomicBool) -> Result<(bool, f64), String> {
    let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
    let server = server(repo_root, models_root, build, SMART_TURN)?;
    let _alone = one_at_a_time_or_cancel(backend_key(build.backend()), stop)?;
    let answer = server
        .run_task(SMART_TURN, serde_json::json!({ "audio": wav, "options": { "threshold": threshold.to_string() } }), stop)
        .map_err(|e| localize(&e))?;
    let data = answer.get("custom_schema_output").or_else(|| answer.get("result").and_then(|r| r.get("custom_schema_output"))).and_then(|o| o.get("data"));
    let p = data.and_then(|d| d.get("probability")).and_then(Value::as_f64).ok_or_else(|| format!("Smart Turn answered without a probability: {answer}"))?;
    Ok((p > threshold, p))
}

/// Every model the server can carry now. A model whose files are not on disk stays out: the server reads each
/// configured model's contract when it starts, and one missing file would stop all of them.
fn models(models_root: &Path) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    if crisperwhisper_installed(models_root) {
        out.push(ModelEntry::crisperwhisper(CRISPERWHISPER, &crisperwhisper_dir(models_root)));
    }
    let higgs = higgs_gguf(models_root);
    if higgs.is_file() {
        out.push(ModelEntry::higgs_tts(HIGGS, &higgs));
    }
    let diar = diar_onnx(models_root);
    if diar.is_file() {
        out.push(ModelEntry::nemotron_3_diar(DIAR, &diar));
    }
    if crate::engines::supertonic::installed(models_root) {
        out.push(ModelEntry::supertonic(SUPERTONIC, &crate::engines::supertonic::dir(models_root)));
    }
    if crate::engines::audio8::installed(models_root) {
        out.push(ModelEntry::audio8_tts(AUDIO8, &crate::engines::audio8::gguf(models_root)));
    }
    let turn = smart_turn_gguf(models_root);
    if turn.is_file() {
        out.push(ModelEntry {
            id: SMART_TURN.to_string(),
            family: "smart_turn".into(),
            path: turn,
            task: "turn".into(),
            mode: acpp_server::Mode::Offline,
            load_options: Map::new(),
            session_options: Map::new(),
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: None,
        });
    }
    // the transcribe.cpp GGUFs, which audio.cpp reads in place
    for id in SERVER_ASR {
        let Some(model) = crate::engines::tcpp_asr::model(id) else { continue };
        let gguf = dub_asr::tcpp::model_path(models_root, model);
        if gguf.is_file() {
            out.push(if id == NEMOTRON { ModelEntry::nemotron_asr(id, &gguf) } else { ModelEntry::parakeet_tdt(id, &gguf) });
        }
    }
    out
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

/// Which memory a deferred unload frees: the processor's (a CPU server) or the card's (any GPU server). A load waits
/// only for the unloads of its own memory, so a busy processor does not hold up the card beside it (the stages stay
/// independent).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UnloadClass {
    Cpu,
    Gpu,
}

/// The memory the server of `backend` takes.
pub(crate) fn unload_class(backend: Backend) -> UnloadClass {
    match backend {
        Backend::Cpu => UnloadClass::Cpu,
        _ => UnloadClass::Gpu,
    }
}

/// How long a waiter sleeps between looks at work it cannot pass yet: short enough that a cancelled job stops waiting
/// at once, long enough not to spin.
const WAIT_POLL: Duration = Duration::from_millis(10);

/// One unload thread, with the memory its model occupied.
struct PendingUnload {
    class: UnloadClass,
    handle: std::thread::JoinHandle<()>,
}

/// Unloads of models let go, each in a thread of its own, so dropping a model while a detached request still holds the
/// gate does not block the TTS host. The handles are kept: a load of another model of the same memory joins them before
/// it starts, so the memory is really free before another weight is loaded. An unload that could not start is kept as a
/// failure of its memory, so the next load reports the cause instead of allocating beside weights that stayed.
#[derive(Default)]
pub(crate) struct PendingUnloads {
    /// The unload threads not joined yet, with the memory each frees.
    queue: std::sync::Mutex<Vec<PendingUnload>>,
    /// One caller drains and joins the unloads of one memory at a time. Without it a second caller would find the queue
    /// drained by the first and load while that first one still waits for an unload to pass the gate. An enqueue takes
    /// `queue` alone, so the thread of a model let go is never held up here by a join in progress.
    joining: std::sync::Mutex<std::collections::HashMap<UnloadClass, &'static std::sync::Mutex<()>>>,
    /// Unloads that never started: their weights may still be resident, and the cause is told to the next loader.
    failures: std::sync::Mutex<Vec<(UnloadClass, String)>>,
}

impl PendingUnloads {
    pub(crate) fn enqueue(&self, class: UnloadClass, handle: std::thread::JoinHandle<()>) {
        self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(PendingUnload { class, handle });
    }

    /// Keeps the reason an unload never started: a load needing that memory must report the cause rather than fail
    /// later with an allocation error while the old weights are still resident.
    pub(crate) fn failed(&self, class: UnloadClass, why: String) {
        self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((class, why));
    }

    fn join_slot(&self, class: UnloadClass) -> &'static std::sync::Mutex<()> {
        let mut slots = self.joining.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.entry(class).or_insert_with(|| Box::leak(Box::new(std::sync::Mutex::new(()))))
    }

    /// Waits until every unload of `class` enqueued before the call has ended, or until the job of the calling thread
    /// is cancelled: an unload still in flight then stays tracked for the next loader of that memory. Errors when an
    /// unload of the memory could not start.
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
        let mut handles: Vec<PendingUnload> = {
            let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *queue).into_iter().partition(|pending| pending.class == class);
            *queue = others;
            mine
        };
        while !handles.is_empty() {
            if cancelled() {
                // the unload keeps running: the next loader of this memory joins it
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

pub(crate) fn defer_unload(server: Arc<Server>, ids: &'static [&'static str]) {
    defer_unload_owned(server, ids.to_vec());
}

/// The same for one model: a recogniser let go on a Live stop knows only the id it was loaded with.
pub(crate) fn defer_unload_one(server: Arc<Server>, id: &'static str) {
    defer_unload_owned(server, vec![id]);
}

fn defer_unload_owned(server: Arc<Server>, ids: Vec<&'static str>) {
    let backend = server.config().backend;
    let class = unload_class(backend);
    match std::thread::Builder::new().name("acpp-unload".into()).spawn(move || {
        let _one = one_at_a_time(backend_key(backend));
        if let Err(e) = server.unload(&ids) {
            tracing::error!("[ERROR] audiocpp_server {} did not unload {ids:?}: {e}", server.pid());
        }
    }) {
        Ok(handle) => pending_unloads().enqueue(class, handle),
        Err(e) => {
            // The weights stay resident: the next load of this memory reports why, instead of allocating beside them
            // and failing with an unrelated out-of-memory.
            let why = t!("acpp-unload-not-started", error = e.to_string());
            tracing::error!("[ERROR] {why}");
            pending_unloads().failed(class, why);
        }
    }
}

/// Waits until the memory is free of the models let go before this call. A cancelled job stops waiting; an unload still
/// in flight stays tracked for the next loader.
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
    server: std::sync::Mutex<Arc<Server>>,
    rate: u32,
    cancel: AtomicBool,
    /// Where its server is started again from when it ends mid-phrase.
    repo_root: PathBuf,
    models_root: PathBuf,
    build: Build,
}

/// `src` as Higgs's codec takes a reference (`media::ref_for_higgs`), kept in the studio's own cache under `cache`, by
/// the source's path, size and time: never beside the source (a library folder, a project, a neighbour's file).
pub(crate) fn prepared_reference(cache: &Path, src: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let stamp = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = blake3::hash(format!("{}|{}|{stamp}", src.display(), meta.len()).as_bytes()).to_hex()[..16].to_string();
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let dst = cache.join(format!("{key}.wav"));
    if !dst.is_file() {
        crate::audio::media::ref_for_higgs(src, &dst)?;
    }
    Ok(dst)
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

/// Asks a phrase of a streaming engine until it comes whole or the attempts run out. `ask` makes one attempt, handing
/// each piece it hears to the consumer; `again` starts the server again when it ended mid-phrase, `alive` says whether
/// it is still there. A drop before the first piece, or after one for a consumer that can be rewound (a project
/// render), is asked again from the start — the dropped attempt is taken back with `rewind` first, so nothing the
/// consumer already has is sounded twice and the block's earlier pieces stay; a live player that has the prefix is not
/// made to hear the phrase over it. `all` is the phrase as finally given.
pub(crate) fn stream_phrase(
    mut ask: impl FnMut(&mut dyn FnMut(&[f32])) -> Result<(), String>,
    mut again: impl FnMut() -> Result<(), String>,
    mut alive: impl FnMut() -> Result<(), String>,
    aloud: bool,
    rewind: &dyn Fn(),
) -> Result<Vec<f32>, String> {
    const ATTEMPTS: usize = 3;
    let mut all: Vec<f32> = Vec::new();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let dropped = match ask(&mut |d: &[f32]| all.extend_from_slice(d)) {
            Ok(()) => return Ok(all),
            Err(e) => e,
        };
        let heard = all.len();
        match after_drop(heard, aloud) {
            AfterDrop::Stop => return Err(dropped),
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
        match alive() {
            // The server is gone: the next attempt needs it back, and its weights load again.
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
    /// On the build of the voicing device chosen in the settings (`tts_backend`, else `local_backend`; В«autoВ» вЂ” see
    /// [`build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Higgs, String> {
        let gguf = higgs_gguf(models_root);
        if !gguf.is_file() {
            return Err(t!("render-higgs-model-missing", path = gguf.display().to_string()));
        }
        let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        let server = server(repo_root, models_root, build, HIGGS)?;
        let rate = server.speech_rate(HIGGS).map_err(|e| localize(&e))?;
        prune_higgs_cache(&reference_cache(repo_root), HIGGS_CACHE_KEEPS);
        Ok(Higgs { server: std::sync::Mutex::new(server), rate, cancel: AtomicBool::new(false), repo_root: repo_root.to_path_buf(), models_root: models_root.to_path_buf(), build })
    }

    fn server(&self) -> Arc<Server> {
        self.server.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn backend(&self) -> Backend {
        self.server().config().backend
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
        self.cancel.store(false, Ordering::SeqCst);
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        let _speaking = one_at_a_time_or_cancel(backend_key(self.backend()), &self.cancel)?;
        let reference = reference.map(|r| prepared_reference(&reference_cache(&self.repo_root), r)).transpose()?;
        let req = SpeechRequest {
            model: HIGGS.to_string(),
            input: text.to_string(),
            voice_ref: reference.map(VoiceRef::Path),
            reference_text: reference_text.filter(|t| !t.trim().is_empty()).map(str::to_string),
            language: None,
            options,
            stall: SPEECH_STALL,
        };
        let cancel = &self.cancel;
        let mut ask = |deliver: &mut dyn FnMut(&[f32])| -> Result<(), String> {
            self.server()
                .speech_stream(&req, cancel, &mut |d| {
                    piece(d);
                    deliver(d);
                    Flow::Continue
                })
                .map(|_| ())
                .map_err(|e| localize(&e))
        };
        let mut again = || -> Result<(), String> {
            let fresh = server(&self.repo_root, &self.models_root, self.build, HIGGS)?;
            *self.server.lock().unwrap_or_else(|p| p.into_inner()) = fresh;
            Ok(())
        };
        let mut alive = || -> Result<(), String> { self.server().check_alive().map_err(|e| localize(&e)) };
        stream_phrase(&mut ask, &mut again, &mut alive, aloud, rewind)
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
mod tests {
    use super::out_of_memory;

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

    /// Higgs on a real server, before and after: `HIGGS_ROOT` вЂ” a studio root with the server under `tools` and Higgs
    /// under `models`, `HIGGS_REF` вЂ” a voice recording. A reference of 0.6 s at 44.1 kHz given as it is cut, and given as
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
        let text = "РџСЂРѕРІРµСЂРєР° РіРѕР»РѕСЃР° РЅР° РєРѕСЂРѕС‚РєРѕРј РѕР±СЂР°Р·С†Рµ.";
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
        let cancelled = higgs.speak(&"Р”Р»РёРЅРЅР°СЏ С„СЂР°Р·Р° РґР»СЏ РѕС‚РјРµРЅС‹ РїРѕСЃСЂРµРґРё СЃРёРЅС‚РµР·Р°. ".repeat(6), None, None, opts(), &mut |_| {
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
        crate::audio::wavio::write_mono_f32(&voices.join("РђРЅРЅР°.wav"), &tone, 44_100).unwrap();
        let before: Vec<String> = crate::voices::list(&voices).0.into_iter().map(|v| v.name).collect();
        let cache = super::reference_cache(root.path());
        let first = super::prepared_reference(&cache, &voices.join("РђРЅРЅР°.wav")).unwrap();
        assert!(first.starts_with(&cache));
        assert_eq!(super::prepared_reference(&cache, &voices.join("РђРЅРЅР°.wav")).unwrap(), first, "kept, not made again");
        assert_eq!(std::fs::read_dir(&voices).unwrap().count(), 1, "nothing beside the voice");
        assert_eq!(crate::voices::list(&voices).0.into_iter().map(|v| v.name).collect::<Vec<_>>(), before);
        let (x, sr) = crate::audio::wavio::read_mono_f32(&first).unwrap();
        assert_eq!(sr, 24_000);
        assert_eq!(x.len() as u64 % crate::audio::media::HIGGS_HOP, 0);
        super::prune_higgs_cache(&cache, std::time::Duration::from_secs(3600));
        assert!(first.is_file(), "a reference made lately stays");
        super::prune_higgs_cache(&cache, std::time::Duration::ZERO);
        assert!(!first.is_file(), "one made longer ago than the cache keeps leaves it");
        assert!(super::prepared_reference(&cache, &voices.join("РђРЅРЅР°.wav")).unwrap().is_file(), "and is made again when asked for");
    }

    /// How long one Smart Turn decision takes on the server of the voicing build (`SMART_ROOT` вЂ” a studio root with the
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
            let clip = work.path().join(format!("{k}.wav"));
            crate::audio::wavio::write_mono_f32(&clip, &x[end - 8 * 16_000..end], 16_000).unwrap();
            let started = std::time::Instant::now();
            let (done, _) = super::turn_finished(&root, &models, &clip, 0.5, &std::sync::atomic::AtomicBool::new(false)).unwrap();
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
