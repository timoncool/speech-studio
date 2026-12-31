//! The studio's audiocpp_server (audio.cpp, through Dub Studio's crate `acpp-server`):
//! CrisperWhisper, Parakeet TDT v3 and Nemotron 3.5 recognition, Nemotron 3 Diarization, and Higgs Audio v3
//! and Supertonic 3 voicing, with the models on disk now. The same server and
//! layout as Dub Studio's, so a model of one program serves the other.

use base64::Engine as _;
use acpp_server::asset::Build;
use crate::app::component_sessions::{JobSnapshot, Lease};
use acpp_server::{AcppError, Backend, Flow, ModelEntry, Server, ServerConfig, SpeechRequest, VoiceRef};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub use speech_engines::acpp::*;
mod placement;
pub(crate) mod tiny;
pub(crate) mod mat3;
pub(super) use placement::{VoicePlacement, voice_stage_target};
#[cfg(test)]
pub(super) use placement::stage_target;
#[cfg(test)]
mod device_tests;
pub(crate) use placement::{instance_config, open_device, probe_lane, probe_target, DeviceSession};
pub(crate) use super::prepared_server::{server_root, server_under_gate};

/// How long a start may take before the server answers `/health` (it loads no model at start).
const READY_WITHIN: Duration = Duration::from_secs(60);
/// The longest wait for the next piece of a phrase; the first one also waits for Higgs to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);

pub(super) const TRANSPORT_ERROR: &str = "audiocpp_server transport: ";

/// A private current-thread runtime drops the socket and the connection driver before the caller releases the gate.
pub(crate) fn request_local(url: &str, body: Option<&Value>, timeout: Duration, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let timeout = tts_host::remaining(timeout)?;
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
                while !cancel.load(Ordering::SeqCst) && tts_host::remaining(timeout).is_ok() {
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
    decode_wav(&bytes, cancel)
}

fn decode_wav(bytes: &[u8], cancel: &AtomicBool) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE"
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize != bytes.len() - 8
    {
        return Err("audiocpp_server: invalid WAV header or length".into());
    }
    let mut file = tempfile::Builder::new().prefix("acpp-").suffix(".wav").tempfile().map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, bytes).map_err(|e| e.to_string())?;
    let (samples, rate) = crate::audio::wavio::read_mono_f32(file.path())?;
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    if rate == 0 || samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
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

/// Wire backend name, not a physical device identity.
pub(crate) fn backend_key(backend: Backend) -> &'static str {
    match backend {
        Backend::Cuda => "cuda",
        Backend::Vulkan => "vulkan",
        Backend::Cpu => "cpu",
        Backend::Metal => "metal",
    }
}

pub(crate) fn detector_gate(model: &str, target: &str) -> Option<String> {
    matches!(model, SMART_TURN | "sava").then(|| format!("turn/{target}"))
}

fn detector_config(config: &ServerConfig) -> bool {
    config.data_dir.ends_with("turn-detector")
}

pub(crate) fn running_legacy(config: &ServerConfig) -> Option<Arc<Server>> {
    if detector_config(config) { acpp_server::SERVERS.running_turn(config.backend) }
    else { acpp_server::SERVERS.running(config.backend) }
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

pub(crate) fn training_gates(group: &crate::engines::hw::MemoryGroup, inventory: &crate::engines::hw::LocalInventory)
    -> Result<Vec<std::sync::MutexGuard<'static, ()>>, &'static str>
{
    use crate::engines::hw::{Availability, DeviceKey, MemoryGroup};
    let mut guards = vec![try_one_at_a_time(backend_key(Backend::Cuda)).ok_or("busy")?];
    let separate = match &inventory.vulkan {
        Availability::Available(cards) => cards.iter().filter(|c| c.visible_index == 0).all(|card| {
            inventory.memory_group(&DeviceKey::Vulkan(card.id.clone()))
                .is_ok_and(|other| other != MemoryGroup::Unknown && &other != group)
        }),
        _ => false,
    };
    if !separate {
        guards.push(try_one_at_a_time(backend_key(Backend::Vulkan)).ok_or("busy")?);
    }
    Ok(guards)
}

/// The same, but a caller that is cancelled while the gate is held by someone else stops waiting instead of sitting
/// through the 20 s the voicing guard gives a cancel: returning from `speak` is what tells the guard the phrase ended.
pub(crate) fn one_at_a_time_or_cancel(key: &str, cancel: &AtomicBool) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    wait_for_gate(key, cancel, &|| false)
}

fn wait_for_gate(key: &str, cancel: &AtomicBool, cancelled: &dyn Fn() -> bool)
    -> Result<MutexGuard<'static, ()>, String>
{
    let gate = gate(key);
    loop {
        if cancelled() { return Err("cancelled".into()); }
        crate::jobs::check_cancelled()?;
        tts_host::remaining(Duration::MAX)?;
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

/// Loose layout for development/legacy installs. All checks of actual
/// availability and identity go through program() below.
pub fn exe(repo_root: &Path, build: Build) -> PathBuf {
    if let Some(p) = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER") {
        return PathBuf::from(p);
    }
    repo_root.join(server_member(build))
}

fn server_member(build: Build) -> String {
    let name = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
    format!("tools/{}/{name}", build.folder())
}

pub(crate) struct Program {
    pub path: PathBuf,
    pub external: bool,
    pub managed: bool,
}

impl Program {
    pub(crate) fn ready(&self, repo: &Path, build: Build) -> bool {
        self.path.is_file() && (self.external || missing_beside(repo, build, &self.path).is_empty())
    }
}

fn external_program() -> Option<Program> {
    std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER")
        .map(|path| Program { path: path.into(), external: true, managed: false })
}

pub(crate) fn program(repo: &Path, build: Build) -> Result<Program, String> {
    if let Some(program) = external_program() { return Ok(program); }
    selected_program(&audio_snapshot(repo)?, build)
}

/// Never let a new catalogue change readiness under a queued job.
pub(crate) fn program_in(snapshot: &JobSnapshot, build: Build) -> Result<Program, String> {
    if let Some(program) = external_program() { return Ok(program); }
    selected_program(snapshot, build)
}

fn selected_program(snapshot: &JobSnapshot, build: Build) -> Result<Program, String> {
    let repo = snapshot.studio_root();
    let selected = snapshot.inspect(repo, server_unit(build), &server_member(build))
        .map_err(|e| format!("{}: {e:#}", server_unit(build)))?;
    Ok(Program { managed: selected.is_some(), external: false, path: selected.unwrap_or_else(|| exe(repo, build)) })
}

/// Launch and keep the exact generation alive, including for short-lived tools
/// that don't use the shared registry.
pub(crate) fn bind_program(snapshot: &JobSnapshot, build: Build, exe: &mut PathBuf) -> Result<Option<Arc<Lease>>, String> {
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some() { return Ok(None); }
    let Some(lease) = selected(snapshot, server_unit(build))? else { return Ok(None); };
    *exe = lease.lookup(&server_member(build)).map_err(|e| e.to_string())?;
    Ok(Some(lease))
}

pub(crate) fn missing_beside(repo_root: &Path, build: Build, program: &Path) -> Vec<&'static str> {
    let beside = program.parent().unwrap_or(program);
    let cuda13 = repo_root.join("models").join("higgs-engine");
    let cuda12 = repo_root.join("models").join("cuda12-runtime");
    acpp_server::asset::missing_libraries(build, &[beside, &cuda13, &cuda12])
}

/// Nemotron 3 Diarization, which the server reads as it is: env SPEECH_STUDIO_SORTFORMER, else
/// `<models>/nemotron-diar/nemotron3_diar_v3.onnx`.
pub fn diar_onnx(models_root: &Path) -> PathBuf {
    std::env::var_os("SPEECH_STUDIO_SORTFORMER")
        .map(PathBuf::from)
        .unwrap_or_else(|| models_root.join(dub_asr::DIAR_MODEL_DIR).join(dub_asr::DIAR_MODEL_FILE))
}

/// Readiness only. Capture and loading use the fallible content snapshot.
pub fn higgs_gguf(models_root: &Path) -> PathBuf {
    use crate::engines::models;
    let Ok(selection) = models::try_load_selection(models_root) else { return PathBuf::new() };
    if selection.get("higgs_model").is_none_or(|v| v == "none") {
        let (dir, quant) = models::resolve_tts(models_root, &selection);
        return dir.join(format!("{quant}.gguf"));
    }
    if let Some(error) = super::tts_host::custom_higgs_status(&selection) {
        tracing::warn!("{error}");
        return PathBuf::new();
    }
    let Some(dir) = selection.get("higgs_model").and_then(Value::as_str) else { return PathBuf::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return PathBuf::new() };
    let mut weights = None;
    for entry in entries {
        let Ok(entry) = entry else { return PathBuf::new() };
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")) {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) || weights.replace(path).is_some() {
                return PathBuf::new();
            }
        }
    }
    weights.unwrap_or_default()
}

pub(super) fn higgs_id(external_version: Option<&str>) -> String {
    if let Some(version) = external_version {
        format!("{HIGGS}-{version}")
    } else {
        HIGGS.to_owned()
    }
}

/// Whether the speech in `piece` (16 kHz mono, the phrase's last seconds up to its end) sounds like a finished turn, by
/// Smart Turn v3.2 on the server the voicing engines use (the same build, no second copy for a 32 MB model): the
/// model's probability, finished when it is over `threshold`. The audio goes inline as Base64 WAV, no file on disk.
pub fn turn_finished(repo_root: &Path, models_root: &Path, piece: &[f32], threshold: f64, stop: &AtomicBool, live_backend: Option<Backend>) -> Result<(bool, f64), String> {
    let build = build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
    smart_turn_under_gate(build.backend(), live_backend, stop, threshold, |held| {
        let server = server_under_gate(repo_root, models_root, build, SMART_TURN, held)?;
        turn_probability(&server, piece, threshold, stop)
    })
}

pub(crate) fn live_turn(plan: &super::asr::ServerPlan, piece: &[f32], threshold: f64,
    stop: &AtomicBool, held: Option<&str>) -> Result<bool, String> {
    if held == Some(plan.key()) {
        return Err(format!("Live ASR ↔ Smart Turn · audio.cpp/{}", plan.key()));
    }
    let _guard = one_at_a_time_or_cancel(plan.key(), stop)?;
    let server = plan.instance()?;
    Ok(turn_probability(&server, piece, threshold, stop)? as f32 > threshold as f32)
}

fn turn_probability(server: &Arc<Server>, piece: &[f32], threshold: f64, stop: &AtomicBool) -> Result<f64, String> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(crate::audio::wavio::encode_wav(piece, 16_000, 1));
    let answer = server
        .run_task(SMART_TURN, serde_json::json!({ "audio_base64": encoded, "options": { "threshold": threshold.to_string() } }), stop)
        .map_err(|e| localize(&e))?;
    turn_score(&answer, threshold).map(|(score, _)| score)
}

pub(crate) fn turn_score(answer: &Value, threshold: f64) -> Result<(f64, bool), String> {
    if !(0.0..=1.0).contains(&threshold) { return Err("invalid_parameter".into()); }
    let output = match (answer.get("custom_schema_output"), answer["result"].get("custom_schema_output")) {
        (Some(output), None) | (None, Some(output)) => output,
        _ => return Err("invalid_score".into()),
    };
    if output["schema"] != "smart_turn.v1" || output.get("schema_id").is_some_and(|id| id != "smart_turn.v1") {
        return Err("unsupported_schema".into());
    }
    let score = output["data"]["probability"].as_f64()
        .filter(|p| (0.0..=1.0).contains(p)).ok_or("invalid_score")?;
    let complete = output["data"]["complete"].as_bool().ok_or("missing_ended")?;
    // Both operands are float in SmartTurnSession, including the threshold parsed by the server.
    if complete != (score as f32 > threshold as f32) { return Err("invalid_score".into()); }
    Ok((score, complete))
}

#[test]
fn eng_routes_turn_gate_never_waits_for_the_stream_it_is_deciding() {
    for backend in ["cpu", "cuda", "vulkan", "metal", "t1-named-card"] {
        let detector = detector_gate(SMART_TURN, backend).unwrap();
        assert_eq!(detector_gate("sava", backend).as_deref(), Some(detector.as_str()));
        assert_ne!(detector, backend);
        assert!(detector_gate(PARAKEET, backend).is_none());
        assert!(!std::ptr::eq(gate(&detector), gate(backend)));
    }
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
    Ok((p as f32 > threshold as f32, p))
}

pub(crate) fn recognition_target(repo: &Path, build: Build, model: &str, snapshot: &JobSnapshot)
    -> Result<Option<String>, String>
{
    // Placement plans before the catalogue is loaded. Use the same route identity
    // that destination() will derive from the configured entry at launch.
    let (family, mode) = if model == ULTRA {
        ("parakeet_tdt", acpp_server::Mode::Offline)
    } else if live_id(ULTRA) == Some(model) {
        ("parakeet_tdt", acpp_server::Mode::Streaming)
    } else if live_id(NEMOTRON) == Some(model) {
        ("nemotron_asr", acpp_server::Mode::Streaming)
    } else {
        return DeviceSession::recognition_target(repo, build, model, snapshot);
    };
    let route = super::profiles::route_id(&serde_json::json!({
        "engine":"audio.cpp", "family":family, "task":"asr", "mode":mode,
        "model":model, "planned_backend":backend_key(build.backend())
    }));
    let target = match snapshot.audio_assignment(&route).map_err(|e| e.to_string())? {
        Some(plan) => Some(plan.candidate.target_id.clone()),
        None => placement::stage_target(&snapshot.audio_stage_binding("asr_backend").map_err(|e| e.to_string())?)?,
    };
    placement::check_external(std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some(), target.is_some())?;
    Ok(target)
}

/// Only a Higgs operation resolves external weights. Other clients never have
/// to read them, even when starting a replacement process.
fn models(models_root: &Path) -> Vec<ModelEntry> {
    let source = match super::models::try_load_selection(models_root) {
        Ok(selection) if selection.get("higgs_model").is_none_or(|value| value == "none") => {
            let (dir, quant) = super::models::resolve_tts(models_root, &selection);
            Some(dir.join(format!("{quant}.gguf")))
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!("{error}");
            None
        }
    };
    catalogue(models_root, source.as_deref().map(|path| (path, None)))
}

fn catalogue(models_root: &Path, higgs: Option<(&Path, Option<&str>)>) -> Vec<ModelEntry> {
    let diar = diar_onnx(models_root);
    let mut models = speech_engines::acpp::server_models(
        models_root,
        higgs.map(|(path, _)| path).filter(|path| path.is_file()),
        diar.is_file().then_some(diar.as_path()),
    );
    if let (Some((_, version)), Some(entry)) = (higgs, models.iter_mut().find(|m| m.id == HIGGS)) {
        entry.id = higgs_id(version);
    }
    let quant = crate::engines::models::qwen_quant(models_root);
    for stress in [false, true] {
        let adapter = stress.then(|| super::qwen_runtime::catalogue_adapter(models_root)
            .unwrap_or_else(|| speech_engines::qwen::dir(models_root).join(speech_engines::qwen::STRESS_LORA)));
        if let Some(qwen) = speech_engines::qwen::base_model(models_root, &quant, adapter.as_deref()) {
            models.push(qwen);
        }
    }
    models
}

pub(crate) fn config(repo_root: &Path, models: Vec<ModelEntry>, build: Build) -> ServerConfig {
    ServerConfig {
        exe: exe(repo_root, build),
        backend: build.backend(),
        device: 0,
        threads: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8).min(16),
        models,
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
    let root = server_root(repo_root, models_root, build, model)?;
    let snapshot = audio_snapshot(&root)?;
    let fallback = AtomicBool::new(false);
    let job = crate::jobs::current();
    let stop = stop.or_else(|| job.as_ref().and_then(|j| j.probe_stop())).unwrap_or(&fallback);
    let _held = one_at_a_time_or_cancel(backend_key(build.backend()), stop)?;
    launch_bound(&root, config(&root, models(models_root), build), build, model, &snapshot, None,
        Some(&placement::Call::backend(stop)))
}

fn with_server_gate<T>(
    backend: Backend, stop: Option<&AtomicBool>, request: impl FnOnce(&MutexGuard<'_, ()>) -> Result<T, String>,
) -> Result<T, String> {
    let key = backend_key(backend);
    let job = crate::jobs::current();
    let stop = stop.or_else(|| job.as_ref().and_then(|job| job.probe_stop()));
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
pub(super) fn open_under_gate(
    repo_root: &Path, models_root: &Path, build: Build, model: &str, held: &MutexGuard<'_, ()>,
) -> Result<Arc<Server>, String> {
    let snapshot = audio_snapshot(repo_root)?;
    open_pinned(repo_root, models_root, build, model, held, &snapshot)
}

pub(crate) fn audio_snapshot(root: &Path) -> Result<JobSnapshot, String> {
    if let Some(snapshot) = crate::jobs::current_components() {
        return Ok(snapshot);
    }
    crate::model_storage::sessions(root).pin().map_err(|e| format!("audio: {e:#}"))
}

pub(crate) fn selected(snapshot: &JobSnapshot, unit: &str) -> Result<Option<Arc<Lease>>, String> {
    match snapshot.acquire(unit) {
        Ok(lease) => Ok(Some(lease)),
        Err(error) if error.to_string() == "not_selected" => Ok(None),
        Err(error) => Err(format!("{unit}: {error:#}")),
    }
}

pub(super) fn open_pinned(
    repo_root: &Path, models_root: &Path, build: Build, model: &str, _held: &MutexGuard<'_, ()>,
    snapshot: &JobSnapshot,
) -> Result<Arc<Server>, String> {
    let config = config(repo_root, models(models_root), build);
    launch(repo_root, config, build, model, snapshot)
}

fn launch(repo: &Path, config: ServerConfig, build: Build, model: &str, snapshot: &JobSnapshot)
    -> Result<Arc<Server>, String>
{
    launch_bound(repo, config, build, model, snapshot, None, None)
}

pub(super) fn with_duplex_server<T>(
    repo: &Path, library: &Path, build: Build, snapshot: &JobSnapshot, entry: &ModelEntry,
    stop: &AtomicBool, run: impl FnOnce(&Arc<Server>) -> Result<T, String>,
) -> Result<T, String> {
    struct Unload(Arc<Server>, String);
    impl Drop for Unload {
        fn drop(&mut self) {
            defer_unload_one(self.0.clone(), std::mem::take(&mut self.1));
        }
    }

    let mut catalogue = models(library);
    catalogue.push(entry.clone());
    let config = config(repo, catalogue, build);
    let pool = PENDING_UNLOADS.pool(build.backend());
    let check = || {
        if stop.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        crate::jobs::check_cancelled()
    };
    // A prior owner can enqueue its unload while we are waiting for its gate.
    let (_held, call) = loop {
        pool.wait(check)?;
        let reservation = placement::acquire(&config, &entry.id, snapshot, stop)?;
        if reservation.1.targeted() || pool.is_idle() { break reservation; }
    };
    check()?;
    let server = launch_bound(repo, config, build, &entry.id, snapshot, None, Some(&call))?;
    let _unload = Unload(server.clone(), entry.id.clone());
    check()?;
    run(&server)
}

pub(crate) const SILERO_MEMBER: &str = "models/silero-vad/silero-vad-v6.2-F32.gguf";

pub(crate) fn giga_entry(snapshot: &JobSnapshot, settings: &super::profiles::GigaSettings)
    -> Result<ModelEntry, String>
{
    let id = settings.model.as_str();
    let base = [GIGAAM, GIGAAM_MULTILINGUAL].into_iter()
        .find(|base| *base == id || live_id(base) == Some(id)).ok_or("unsupported_model")?;
    let (unit, member) = super::recognition::recognition_member(base)?;
    let lease = snapshot.acquire(unit).map_err(|e| e.to_string())?;
    if lease.generation() != settings.generation { return Err("generation_changed".into()); }
    let weights = lease.lookup(&member).map_err(|e| e.to_string())?;
    let vad = settings.silero.as_ref().map(|generation| -> Result<PathBuf, String> {
        let lease = snapshot.acquire("silero-vad").map_err(|e| e.to_string())?;
        if lease.generation() != generation { return Err("generation_changed".into()); }
        lease.lookup(SILERO_MEMBER).map_err(|e| e.to_string())
    }).transpose()?;
    if id != base {
        return Ok(giga_live(id, &weights, vad.as_deref(), settings.future)?);
    }
    let mut entry = ModelEntry::gigaam_asr(id, &weights);
    if let Some(path) = vad {
        entry.session_options.insert("gigaam_asr.vad_model_path".into(),
            Value::String(path.to_str().ok_or("invalid_layout")?.into()));
    }
    Ok(entry)
}

// DeviceSession::recognition owns the addressed gate and builds the catalogue synchronously.
tokio::task_local! {
    pub(super) static PROFILE_ENTRY: ModelEntry;
}

pub(crate) fn server_unit(build: Build) -> &'static str {
    match build {
        Build::Cuda13 => "audiocpp-cuda13",
        Build::Cuda12 => "audiocpp-cuda12",
        Build::Cpu => "audiocpp-cpu",
        Build::Vulkan => "audiocpp-vulkan",
        Build::Metal => "audiocpp-metal",
    }
}

fn launch_bound(repo: &Path, mut config: ServerConfig, build: Build, model: &str, snapshot: &JobSnapshot,
    profile: Option<&super::profiles::synthesis::Session>, call: Option<&placement::Call<'_>>) -> Result<Arc<Server>, String>
{
    let probe_entry = PROFILE_ENTRY.try_with(Clone::clone).ok();
    if let Some(entry) = &probe_entry {
        if entry.id != model { return Err("selection_changed".into()); }
        config.models.retain(|old| old.id != model);
        config.models.push(entry.clone());
    }
    #[cfg(speech_profile = "index_tail")]
    if model == super::profiles::INDEX_MODEL {
        let entry = match profile { Some(profile) => profile.entry(),
            None => probe_entry.clone().ok_or("profile_required")? };
        if entry.id != model { return Err("generation_changed".into()); }
        config.models.retain(|old| old.id != model);
        config.models.push(entry);
    }
    let detector = call.is_some_and(placement::Call::recognition_lane)
        && detector_gate(model, backend_key(build.backend())).is_some();
    let placement = placement::resolve(&config, model, snapshot, call)?;
    if placement.as_ref().is_some_and(|p| p.build != build)
        && config.models.iter().any(|m| m.id == model && m.family == crate::components::amphion::UNIT)
    {
        return Err("backend_conflict".into());
    }
    placement::Placement::verify_voice(placement.as_ref(), build, snapshot)?;
    let build = placement.as_ref().map_or(build, |p| p.build);
    if placement.is_some() {
        config.exe = exe(repo, build);
        config.data_dir = repo.join("logs").join(build.folder());
    }
    let mut leases = Vec::new();
    let program = bind_program(snapshot, build, &mut config.exe)?;
    let mut managed_voice = None;
    if model == VOXCPM2 {
        if let Some(lease) = selected(snapshot, VOXCPM2)? {
            if !program.as_ref().is_some_and(|p| p.is_audio_server(build)) {
                return Err("compatible_server_required".into());
            }
            let path = lease.lookup(speech_setup::VOXCPM2_FILE.dest_rel).map_err(|e| e.to_string())?;
            bind_model(&mut config, model, &path)?;
            managed_voice = Some(config.models.iter().find(|m| m.id == model && m.path == path)
                .ok_or("generation_changed")?.clone());
            leases.push(lease);
        }
    }
    leases.extend(program);
    if config.models.iter().any(|entry| entry.id == model && entry.family == "tinyasr") {
        use crate::app::component_sessions::tinyasr as packs;
        let lease = snapshot.acquire(model).map_err(|e| e.to_string())?;
        let path = packs::model_path(&lease, packs::release(&lease), lease.generation())
            .map_err(|e| e.to_string())?;
        if config.models.iter().find(|m| m.id == model) != Some(&ModelEntry::tinyasr(model, &path)) {
            return Err("generation_changed".into());
        }
        leases.push(lease);
    }
    if let Some(source) = super::profiles::analysis::asset(model) {
        let (mut registered, lease) = source.leased(snapshot)?;
        let entry = config.models.iter().find(|entry| entry.id == model).ok_or("model_missing")?;
        if model == super::profiles::analysis::UNIFIED_LIVE || entry.family == "nemotron_3_diar" {
            registered.session_options.clone_from(&entry.session_options);
        }
        if &registered != entry { return Err("generation_changed".into()); }
        leases.push(lease);
    }
    #[cfg(speech_profile = "index_tail")]
    if model == super::profiles::INDEX_MODEL {
        let lease = snapshot.acquire(super::profiles::INDEX_PACKAGE).map_err(|_| "package_not_selected")?;
        let path = lease.lookup(super::profiles::INDEX_MEMBER).map_err(|_| "artifact_missing")?;
        if profile.is_some_and(|p| p.path != path || p.generation() != lease.generation())
            || profile.is_none() && probe_entry.as_ref() != Some(&super::profiles::index_entry(&path))
        { return Err("generation_changed".into()); }
        leases.push(lease);
    }
    let weights = match model {
        SMART_TURN => Some(("smart-turn", "smart-turn/smart-turn-v3.2-f32.gguf".into())),
        HIGGS if std::env::var_os("SPEECH_STUDIO_HIGGS_MODEL").is_none() => {
            let entry = config.models.iter().find(|m| m.id == HIGGS).ok_or_else(|| t!("render-model-changed"))?;
            match entry.path.file_name().and_then(|s| s.to_str()) {
                Some("q8_0.gguf") => Some(("higgs", "higgs-q8_0/q8_0.gguf".into())),
                Some("q6_k.gguf") => Some(("higgs-q6_k", "higgs-q6_k/q6_k.gguf".into())),
                Some("q4_k_m.gguf") => Some(("higgs-q4_k_m", "higgs-q4_k_m/q4_k_m.gguf".into())),
                _ => None,
            }
        }
        "silero-vad" => Some(("silero-vad", format!("{}/{}", acpp_server::recognition::VAD.dir, acpp_server::recognition::VAD.file))),
        "langid" => Some(("langid", format!("{}/{}", acpp_server::recognition::LANGID.dir, acpp_server::recognition::LANGID.file))),
        AUDIO8 => Some(("audio8", format!("audio8/{}", speech_engines::audio8::GGUF))),
        CRISPERWHISPER if std::env::var_os("SPEECH_STUDIO_CRISPERWHISPER").is_none() =>
            Some(("crisperwhisper-turbo", format!("{CRISPERWHISPER_DIR}/model.safetensors"))),
        _ => SERVER_ASR.iter().find(|&&id| id == model || live_id(id) == Some(model))
            .and_then(|id| acpp_server::recognition::model(id)).map(|m| (m.component, format!("{}/{}", m.dir, m.file))),
    };
    if let Some((unit, member)) = weights {
        if let Some(lease) = selected(snapshot, unit)? {
            let path = lease.lookup(&format!("models/{member}")).map_err(|e| e.to_string())?;
            bind_model(&mut config, model, &path)?;
            leases.push(lease);
            if let Some(vad) = config.models.iter().find(|m| m.id == model && m.family == "gigaam_asr")
                .and_then(|m| m.session_options.get("gigaam_asr.vad_model_path"))
            {
                let lease = snapshot.acquire("silero-vad").map_err(|e| e.to_string())?;
                let member = lease.lookup(SILERO_MEMBER).map_err(|e| e.to_string())?;
                if member.to_str().is_none() || member.to_str() != vad.as_str() {
                    return Err("generation_changed".into());
                }
                leases.push(lease);
            }
        }
    }
    if let Some(profile) = profile {
        let entry = config.models.iter_mut().find(|m| m.id == model).ok_or("model_missing")?;
        let permitted = model == AUDIO8;
        #[cfg(speech_profile = "index_tail")]
        let permitted = permitted || model == super::profiles::INDEX_MODEL;
        if !permitted || entry.path != profile.path || entry.id != model || build.backend() != profile.build.backend() {
            return Err("generation_changed".into());
        }
        *entry = profile.entry();
        profile.verify()?;
    }
    if detector {
        config.models.retain(|entry| entry.id == model);
        config.data_dir.push("turn-detector");
    }
    if matches!(model, speech_engines::qwen::ENGINE | speech_engines::qwen::ENGINE_STRESS)
        || (placement.is_some() && model == SUPERTONIC)
    {
        let entry = config.models.iter().find(|entry| entry.id == model).ok_or("model_missing")?;
        leases.extend(voice_leases(entry, |unit| selected(snapshot, unit),
            |lease, member| lease.lookup(member).map_err(|e| e.to_string()))?);
    }
    let checked_voice = |server: Arc<Server>| -> Result<Arc<Server>, String> {
        if let Some(entry) = managed_voice.as_ref() {
            let fallback = AtomicBool::new(false);
            let job = crate::jobs::current();
            let stop = job.as_ref().and_then(|j| j.probe_stop()).unwrap_or(&fallback);
            instance_config(&server).and_then(|config|
                crate::components::capabilities::check_voice(&config, entry, build, stop))
                .inspect_err(|_| defer_unload(server.clone(), &[VOXCPM2]))?;
        }
        Ok(server)
    };
    if let Some(placement) = placement {
        validate_config(repo, &config, build, model)?;
        return placement.start(config, model, snapshot, leases, call).and_then(checked_voice);
    }
    // Private programs and GGUFs run in a separate process. Registry::get now
    // swaps only an idle child, and only after its replacement reports ready.
    let pins = leases.iter().filter(|lease| lease.isolated_audio())
        .map(|lease| lease.child_pin().map(|pin| (lease.generation(), pin)).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let active = running_legacy(&config);
    let server = reuse_or_replace(config, model, active, !pins.is_empty(),
        Server::config, Server::alive, |config| configured_server(repo, config, build, model))?;
    for (generation, pin) in pins { server.retain_generation(generation, pin); }
    for lease in leases {
        lease.confirm(lease.generation(), lease.isolated_audio()).map_err(|e| e.to_string())?;
    }
    checked_voice(server)
}

// Stress is independent of the quantisation. Validate the exact option the
// server will see, and retain both pins even when only the LoRA changed.
fn voice_leases<L>(entry: &ModelEntry, mut acquire: impl FnMut(&str) -> Result<Option<L>, String>,
    lookup: impl Fn(&L, &str) -> Result<PathBuf, String>) -> Result<Vec<L>, String>
{
    use speech_engines::qwen;
    if entry.id != qwen::ENGINE_STRESS {
        return Ok(voice_lease(entry, acquire, lookup)?.into_iter().collect());
    }
    let &(quant, _, _) = qwen::QUANTS.iter().find(|(_, _, base)| entry.path.ends_with(*base))
        .ok_or("generation_changed")?;
    let root = entry.path.parent().and_then(Path::parent).ok_or("generation_changed")?;
    let adapter = acquire(qwen::STRESS_UNIT)?;
    let path = match &adapter {
        Some(lease) => lookup(lease, &format!("models/{}/{}", qwen::DIR, qwen::STRESS_LORA))?,
        None => super::qwen_runtime::catalogue_adapter(root)
            .unwrap_or_else(|| qwen::dir(root).join(qwen::STRESS_LORA)),
    };
    let expected = qwen::base_model(root, quant, Some(&path)).ok_or("model_missing")?;
    if *entry != expected { return Err("generation_changed".into()); }
    let plain = qwen::base_model(root, quant, None).ok_or("model_missing")?;
    let base = voice_lease(&plain, acquire, lookup)?;
    Ok(base.into_iter().chain(adapter).collect())
}

// These voices already build their catalogue from the leased directory. Never
// substitute a newer generation for the one the caller validated.
fn voice_lease<L>(entry: &ModelEntry, acquire: impl FnOnce(&str) -> Result<Option<L>, String>,
    lookup: impl Fn(&L, &str) -> Result<PathBuf, String>) -> Result<Option<L>, String>
{
    use speech_engines::{qwen, supertonic};
    let (lease, expected) = match entry.id.as_str() {
        SUPERTONIC => {
            let Some(lease) = acquire(supertonic::DIR)? else { return Ok(None) };
            let marker = lookup(&lease, "models/supertonic3/onnx/tts.json")?;
            if marker != entry.path.join("onnx/tts.json") { return Err("generation_changed".into()); }
            (lease, ModelEntry::supertonic(SUPERTONIC, &entry.path))
        }
        qwen::ENGINE | qwen::ENGINE_STRESS => {
            let &(quant, _, base) = qwen::QUANTS.iter().find(|(_, _, base)| entry.path.ends_with(*base))
                .ok_or("generation_changed")?;
            let unit = match quant {
                "Q4_K_M" => qwen::ENGINE,
                "Q8_0" => "qwen3-tts-q8_0",
                _ => return Err("generation_changed".into()),
            };
            let Some(lease) = acquire(unit)? else { return Ok(None) };
            let member = |name: &str| lookup(&lease, &format!("models/{}/{name}", qwen::DIR));
            let talker = member(base)?;
            let dir = talker.parent().ok_or("generation_changed")?;
            let stress = entry.id == qwen::ENGINE_STRESS;
            if talker != entry.path || member(qwen::CODEC)? != dir.join(qwen::CODEC)
                || stress && member(qwen::STRESS_LORA)? != dir.join(qwen::STRESS_LORA) {
                return Err("generation_changed".into());
            }
            let root = dir.parent().ok_or("generation_changed")?;
            let expected = qwen::server_model(root, quant, stress).ok_or("model_missing")?;
            (lease, expected)
        }
        _ => return Err("unsupported_mode".into()),
    };
    if entry != &expected { return Err("generation_changed".into()); }
    Ok(Some(lease))
}

#[test]
fn russian_base_pins_both_generations_and_rejects_a_substituted_adapter() {
    use speech_engines::qwen;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("base");
    let old = tmp.path().join("previous");
    let new = tmp.path().join("active");
    let root = base.join("models");
    let adapter = |p: &Path| qwen::dir(&p.join("models")).join(qwen::STRESS_LORA);
    for folder in [&base, &old, &new] {
        std::fs::create_dir_all(adapter(folder).parent().unwrap()).unwrap();
        std::fs::write(adapter(folder), b"adapter").unwrap();
    }
    std::fs::write(qwen::dir(&root).join(qwen::CODEC), b"codec").unwrap();
    for (quant, unit) in [("Q4_K_M", qwen::ENGINE), ("Q8_0", "qwen3-tts-q8_0")] {
        std::fs::write(qwen::talker(&root, quant, true).unwrap(), b"base").unwrap();
        let pins = |entry: &ModelEntry, active: &Path| voice_leases(entry, |id| match id {
            qwen::STRESS_UNIT => Ok(Some(active.to_owned())),
            id if id == unit => Ok(Some(base.clone())),
            _ => panic!("unrelated module {id}"),
        }, |p, member| Ok(p.join(member)));
        let plain = qwen::server_model(&root, quant, false).unwrap();
        assert_eq!(pins(&plain, &new).unwrap(), [base.clone()]);
        let before = qwen::base_model(&root, quant, Some(&adapter(&old))).unwrap();
        let mut active = qwen::base_model(&root, quant, Some(&adapter(&new))).unwrap();
        assert_eq!(active.path, plain.path);
        assert_eq!(active.session_options["qwen3_tts.lora_scale"], "2");
        assert_eq!(pins(&active, &new).unwrap(), [base.clone(), new.clone()]);
        assert!(pins(&active, &old).is_err());
        assert!(pins(&active, &tmp.path().join("missing")).is_err());
        assert_eq!(pins(&before, &old).unwrap(), [base.clone(), old.clone()]);
        active.session_options.insert("qwen3_tts.lora_scale".into(), "3".into());
        assert!(pins(&active, &new).is_err());
        let colocated = qwen::server_model(&root, quant, true).unwrap();
        assert!(pins(&colocated, &new).is_err());
        assert!(voice_leases::<PathBuf>(&colocated, |_| Err("pin_mismatch".into()),
            |_, _| unreachable!()).is_err());
    }
}

pub(crate) fn bind_model(config: &mut ServerConfig, model: &str, path: &Path) -> Result<(), String> {
    let root = path.parent().and_then(Path::parent).ok_or_else(|| t!("render-model-changed"))?;
    let mut entries = speech_engines::acpp::server_models(root, (model == HIGGS).then_some(path), None);
    if let Some(bound) = config.models.iter().find(|m| m.id == model && m.family == "gigaam_asr" && m.path == path) {
        let entry = entries.iter_mut().find(|m| m.id == model).ok_or("model_missing")?;
        entry.session_options = bound.session_options.clone();
    }
    let pair = SERVER_ASR.iter().find(|&&id| live_id(id) == Some(model) || id == model);
    let wanted = |id: &str| id == model || pair.is_some_and(|&base| base == id || live_id(base) == Some(id));
    if !path.is_file() || !entries.iter().any(|entry| entry.id == model) {
        return Err(t!("acpp-no-model", model = model.to_string()));
    }
    config.models.retain(|entry| !wanted(&entry.id));
    config.models.extend(entries.into_iter().filter(|entry| wanted(&entry.id)));
    Ok(())
}

#[cfg(test)]
pub(crate) fn shared_or_start<S>(
    requested: ServerConfig, model: &str, running: Option<Arc<S>>,
    config: impl FnOnce(&S) -> &ServerConfig, alive: impl FnOnce(&S) -> bool,
    start: impl FnOnce(ServerConfig) -> Result<Arc<S>, String>,
) -> Result<Arc<S>, String> {
    reuse_or_replace(requested, model, running, false, config, alive, start)
}

fn reuse_or_replace<S>(
    requested: ServerConfig, model: &str, running: Option<Arc<S>>, isolated: bool,
    config: impl FnOnce(&S) -> &ServerConfig, alive: impl FnOnce(&S) -> bool,
    start: impl FnOnce(ServerConfig) -> Result<Arc<S>, String>,
) -> Result<Arc<S>, String> {
    // Do not churn a healthy process just because an unrelated loose Higgs
    // disappeared. Never equate different packaged generations.
    let without_higgs = |config: &ServerConfig| {
        let mut config = config.clone();
        config.models.retain(|m| m.id != HIGGS && !m.id.starts_with("higgs-custom-"));
        config
    };
    if let Some(server) = running {
        let current = config(&server);
        let managed = |path: &Path| path.iter().any(|part| part == ".speech-generations");
        let replaces_generation = (requested.exe != current.exe && (managed(&requested.exe) || managed(&current.exe)))
            || current.models.iter().any(|old| requested.models.iter().any(|new|
                old.id == new.id && old.path != new.path && (managed(&old.path) || managed(&new.path))));
        if replaces_generation {
            if !isolated && alive(&server) {
                return Err("audio: restart_required".into());
            }
            // Don't let this lookup itself make the registry report Busy.
            drop(server);
            return start(requested);
        }
        if model != HIGGS && !model.starts_with("higgs-custom-")
            && requested.models.iter().any(|m| m.id == model)
            && without_higgs(&requested) == without_higgs(current) && alive(&server)
        {
            return Ok(server);
        }
    }
    start(requested)
}

fn validate_config(repo_root: &Path, config: &ServerConfig, build: Build, model: &str) -> Result<(), String> {
    if !config.exe.is_file() {
        return Err(t!("acpp-no-server", path = config.exe.display().to_string()));
    }
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        let missing = missing_beside(repo_root, build, &config.exe);
        if !missing.is_empty() {
            return Err(t!("acpp-no-libraries", files = missing.join(", ")));
        }
    }
    if !config.models.iter().any(|m| m.id == model) {
        return Err(t!("acpp-no-model", model = model.to_string()));
    }
    Ok(())
}

fn configured_server(repo_root: &Path, config: ServerConfig, build: Build, model: &str) -> Result<Arc<Server>, String> {
    validate_config(repo_root, &config, build, model)?;
    if tts_host::controlled() && !running_legacy(&config)
        .is_some_and(|running| running.config() == &config && running.alive())
    {
        tts_host::server_session(None)?;
    }
    let ready = tts_host::remaining(READY_WITHIN)?;
    let attempt = std::cell::RefCell::new(None);
    let prepare = |command: &mut std::process::Command| {
        let identity = std::fs::File::open(&config.exe)
            .and_then(|file| speech_setup::opened_identity(&file));
        *attempt.borrow_mut() = Some((placement::instance_path(command), identity));
    };
    let server = if detector_config(&config) {
        acpp_server::SERVERS.get_turn(&config, ready, &prepare)
    } else {
        acpp_server::SERVERS.get(&config, ready, &prepare)
    }.map_err(|e| localize(&e))?;
    if let Some((path, identity)) = attempt.into_inner() {
        placement::record_instance(&server, path?)?;
        if !detector_config(&config) {
            let mut generations = super::GENERATIONS.lock().unwrap_or_else(|e| e.into_inner());
            super::remember_server_spawn(&mut generations, &config.exe,
                identity.map_err(|e| e.to_string())?, server.pid())?;
        }
    }
    tracing::info!("audiocpp_server {} ({build:?}) carries {:?}", server.pid(), config.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
    Ok(server)
}

// A process can survive an explicit model unload. Its Arc alone is not a warm-weight receipt.
struct LoadedWeights {
    server: std::sync::Weak<Server>,
    model: String,
    generation: Arc<()>,
    unload_error: Option<String>,
}

static WEIGHTS: Mutex<Vec<LoadedWeights>> = Mutex::new(Vec::new());

pub(super) fn speech_session(server: &Arc<Server>, model: &str) -> Result<(), String> {
    if !tts_host::controlled() {
        return Ok(());
    }
    tts_host::observe_session(server, model)?;
    let mut weights = WEIGHTS.lock().unwrap_or_else(|p| p.into_inner());
    weights.retain(|entry| entry.server.strong_count() != 0);
    let target = Arc::downgrade(server);
    if let Some(entry) = weights.iter().find(|entry| entry.server.ptr_eq(&target) && entry.model == model) {
        if let Some(error) = &entry.unload_error {
            return Err(error.clone());
        }
        return tts_host::server_session(Some(&entry.generation));
    }
    let generation = Arc::new(());
    tts_host::server_session(Some(&generation))?;
    weights.push(LoadedWeights { server: target, model: model.into(), generation, unload_error: None });
    Ok(())
}

fn unload_under_gate(server: &Arc<Server>, ids: &[&str]) -> Result<(), String> {
    let error = server.unload(ids).err().map(|e| localize(&e));
    if let Some(error) = &error {
        tracing::error!("[ERROR] audiocpp_server {} did not unload {ids:?}: {error}", server.pid());
    }
    let target = Arc::downgrade(server);
    WEIGHTS.lock().unwrap_or_else(|p| p.into_inner()).retain_mut(|entry| {
        if entry.server.ptr_eq(&target) && ids.contains(&entry.model.as_str()) {
            entry.unload_error.clone_from(&error);
            return error.is_some();
        }
        entry.server.strong_count() != 0
    });
    error.map_or(Ok(()), Err)
}

/// Frees the memory of these models on every running server; their next request loads them again.
pub fn unload(ids: &[&str]) {
    placement::unload(ids);
    // The unload is a request to each running server: freeing a model while a phrase streams drops that phrase. Each
    // server is unloaded under its own gate, which is released before the next one is waited for, so an idle card does
    // not sit behind a busy processor.
    for backend in [Backend::Cuda, Backend::Vulkan, Backend::Cpu, Backend::Metal] {
        if let Some(detector) = acpp_server::SERVERS.running_turn(backend) {
            let present: Vec<_> = ids.iter().copied().filter(|id| detector.config().models.iter().any(|m| m.id == *id)).collect();
            if !present.is_empty() {
                let _one = one_at_a_time(&format!("turn/{}", backend_key(backend)));
                if running_legacy(detector.config()).is_some_and(|current| Arc::ptr_eq(&detector, &current)) {
                    let _ = unload_under_gate(&detector, &present);
                }
            }
        }
        let Some(server) = acpp_server::SERVERS.running(backend) else { continue };
        let present: Vec<&str> = ids.iter().copied().filter(|id| server.config().models.iter().any(|m| m.id == *id)).collect();
        if present.is_empty() {
            continue;
        }
        let _one = one_at_a_time(backend_key(backend));
        if !acpp_server::SERVERS.running(backend).is_some_and(|current| Arc::ptr_eq(&server, &current)) {
            continue;
        }
        let _ = unload_under_gate(&server, &present);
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
pub(crate) fn defer_unload_one(server: Arc<Server>, id: impl AsRef<str> + Send + 'static) {
    defer_unload_owned(server, vec![id]);
}

fn defer_unload_owned(server: Arc<Server>, ids: Vec<impl AsRef<str> + Send + 'static>) {
    defer_unload_pinned(server, ids, ());
}

fn defer_unload_pinned(server: Arc<Server>, ids: Vec<impl AsRef<str> + Send + 'static>, pin: impl Send + 'static) {
    if let Some(address) = placement::address(&server) {
        placement::defer(address, server, ids, pin);
        return;
    }
    let backend = server.config().backend;
    let pid = server.pid();
    let unload = move || {
        let _pin = pin;
        let key = backend_key(backend);
        let turn = detector_config(server.config()).then(|| format!("turn/{key}"));
        let _one = one_at_a_time(turn.as_deref().unwrap_or(key));
        if !running_legacy(server.config()).is_some_and(|current| Arc::ptr_eq(&server, &current)) {
            return;
        }
        let ids: Vec<&str> = ids.iter().map(AsRef::as_ref).collect();
        let _ = unload_under_gate(&server, &ids);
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
pub(super) fn out_of_memory(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("failed to allocate") || e.contains("out of memory") || e.contains("cudamalloc")
}

/// The build and model belong to the voice, but another user of the backend can replace its process
/// between phrases. The cached handle is for unloading, not for choosing the next request's server.
pub(super) struct SpeechServer<S = Server, M = &'static str> {
    repo_root: PathBuf,
    models_root: PathBuf,
    build: Build,
    model: M,
    current: Mutex<Arc<S>>,
}

pub(super) struct SpeechInstance {
    server: Arc<Server>,
    config: ServerConfig,
}

impl SpeechInstance {
    fn new(server: Arc<Server>) -> Result<Self, String> {
        Ok(Self { config: instance_config(&server)?, server })
    }

    pub(super) fn config(&self) -> &ServerConfig { &self.config }
}

impl std::ops::Deref for SpeechInstance {
    type Target = Arc<Server>;
    fn deref(&self) -> &Self::Target { &self.server }
}

impl SpeechServer {
    pub(super) fn load_profile(repo: &Path, library: &Path, profile: &super::profiles::synthesis::Session)
        -> Result<(Self, u32), String>
    {
        let stop = AtomicBool::new(false);
        let job = crate::jobs::current();
        let cancel = job.as_ref().and_then(|job| job.probe_stop()).unwrap_or(&stop);
        let held = one_at_a_time_or_cancel(backend_key(profile.build.backend()), cancel)?;
        crate::jobs::check_cancelled()?;
        let server = launch_bound(repo, config(repo, models(library), profile.build), profile.build,
            AUDIO8, &audio_snapshot(repo)?, Some(profile), Some(&placement::Call::backend(cancel)))?;
        if cancel.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        let rate = server.speech_rate(AUDIO8).map_err(|e| localize(&e))?;
        drop(held);
        Ok((Self { repo_root: repo.into(), models_root: library.into(), build: profile.build,
            model: AUDIO8, current: Mutex::new(server) }, rate))
    }

    #[cfg(speech_profile = "index_tail")]
    pub(super) fn load_index(repo: &Path, library: &Path, profile: &super::profiles::synthesis::Session)
        -> Result<Self, String>
    {
        let stop = AtomicBool::new(false);
        let job = crate::jobs::current();
        let cancel = job.as_ref().and_then(|job| job.probe_stop()).unwrap_or(&stop);
        let held = one_at_a_time_or_cancel(backend_key(profile.build.backend()), cancel)?;
        crate::jobs::check_cancelled()?;
        let server = launch_bound(repo, config(repo, models(library), profile.build), profile.build,
            super::profiles::INDEX_MODEL, &audio_snapshot(repo)?, Some(profile), Some(&placement::Call::backend(cancel)))?;
        if cancel.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        drop(held);
        Ok(Self { repo_root: repo.into(), models_root: library.into(), build: profile.build,
            model: super::profiles::INDEX_MODEL, current: Mutex::new(server) })
    }

    pub(super) fn refresh_profile(&self, held: &MutexGuard<'_, ()>, stop: &AtomicBool,
        profile: &super::profiles::synthesis::Session) -> Result<SpeechInstance, String>
    {
        self.refresh_with(held, stop, |repo, library, build, model, _| {
            launch_bound(repo, config(repo, models(library), build), build, model, &audio_snapshot(repo)?,
                Some(profile), Some(&placement::Call::backend(stop)))
        }).and_then(SpeechInstance::new)
    }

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

    pub(super) fn refresh(&self, held: &MutexGuard<'_, ()>, stop: &AtomicBool) -> Result<SpeechInstance, String> {
        let server = self.refresh_with(held, stop, server_under_gate)?;
        if self.model == SUPERTONIC {
            speech_session(&server, self.model)?;
        }
        SpeechInstance::new(server)
    }
}

impl<S, M> SpeechServer<S, M> {
    pub(super) fn backend(&self) -> Backend {
        self.build.backend()
    }

    pub(super) fn current(&self) -> Arc<S> {
        self.current.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

}

impl<S> SpeechServer<S> {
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

use super::tts_host::{self, Model};

const HIGGS_SIDECARS: [&str; 5] = [
    "config.json", "tokenizer.json", "tokenizer_config.json",
    "higgs_audio_v2_tokenizer_config.json", "chat_template.jinja",
];

fn higgs_input(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".gguf") || HIGGS_SIDECARS.iter().any(|input| name.eq_ignore_ascii_case(input))
}

#[cfg(windows)]
mod changes {
    use crate::platform::win_changes::Reader;
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::sync::mpsc;
    use windows_sys::Win32::Foundation::HANDLE;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(file: HANDLE, class: i32, data: *mut std::ffi::c_void, size: u32) -> i32;
    }

    #[derive(Debug, PartialEq)]
    struct Stamp {
        id: [u64; 3],
        change_time: u64,
        length: u64,
    }

    impl Stamp {
        fn read(file: &File) -> io::Result<Self> {
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("invalid Higgs input"));
            }
            // FILE_ID_INFO (volume and 128-bit ID), FILE_BASIC_INFO (four
            // timestamps followed by attributes and alignment padding).
            let mut id = [0u64; 3];
            let mut basic = [0u64; 5];
            for (class, data) in [(18, id.as_mut_slice()), (0, basic.as_mut_slice())] {
                let size = std::mem::size_of_val(data) as u32;
                if unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), class, data.as_mut_ptr().cast(), size) } == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(Self { id, change_time: basic[3], length: metadata.len() })
        }
    }

    pub(crate) struct Pins {
        _directory: File,
        files: BTreeMap<OsString, File>,
    }

    impl Pins {
        pub(super) fn open(dir: &Path) -> io::Result<Self> {
            let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02000000).open(dir)?;
            let mut files = BTreeMap::new();
            for item in std::fs::read_dir(dir)? {
                let item = item?;
                let name = item.file_name();
                if !super::higgs_input(&name.to_string_lossy()) {
                    continue;
                }
                // FILE_SHARE_READ only: exclude existing writers and deny new
                // write/delete handles, including access through a hard link.
                let file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(item.path())?;
                files.insert(name, file);
            }
            Ok(Self { _directory: directory, files })
        }

        fn stamps(&self) -> io::Result<BTreeMap<OsString, Stamp>> {
            self.files.iter().map(|(name, file)| Ok((name.clone(), Stamp::read(file)?))).collect()
        }

        pub(super) fn complete(&self, dir: &Path) -> io::Result<bool> {
            let mut count = 0;
            for item in std::fs::read_dir(dir)? {
                let name = item?.file_name();
                if super::higgs_input(&name.to_string_lossy()) {
                    if !self.files.contains_key(&name) {
                        return Ok(false);
                    }
                    count += 1;
                }
            }
            Ok(count == self.files.len())
        }
    }



    #[derive(Debug)]
    pub(super) struct Watch {
        requests: mpsc::Sender<mpsc::Sender<io::Result<bool>>>,
        inputs: BTreeMap<OsString, Stamp>,
    }

    impl Watch {
        pub(super) fn new(dir: &std::path::Path) -> io::Result<Self> {
            // The idle observer does not reserve write or delete access.
            let directory = OpenOptions::new().read(true).share_mode(7).custom_flags(0x42000000).open(dir)?;
            // Windows cancels outstanding I/O on issuing-thread exit.
            // Phrase workers may exit after either initial issue or rearm.
            let (requests, checks) = mpsc::channel::<mpsc::Sender<io::Result<bool>>>();
            let (started, ready) = mpsc::channel();
            // Dropping the sole sender ends the loop and drains I/O via
            // Reader::drop. A TLS destructor must not join under the loader lock.
            std::thread::Builder::new().name("higgs-watch".into()).spawn(move || {
                let mut reader = match Reader::new(directory, 0x5d) {
                    Ok(reader) => reader,
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return;
                    }
                };
                if started.send(Ok(())).is_err() { return; }
                for reply in checks {
                    let result = reader.drain(|_, name| Ok(!super::higgs_input(name)));
                    let valid = matches!(result, Ok(true));
                    if reply.send(result).is_err() || !valid {
                        break;
                    }
                }
            })?;
            ready.recv().map_err(|_| io::Error::other("Higgs observer failed to start"))??;
            Ok(Self { requests, inputs: Pins::open(dir)?.stamps()? })
        }

        pub(super) fn pin(&self, dir: &Path) -> io::Result<Pins> {
            let pins = Pins::open(dir)?;
            if pins.stamps()? != self.inputs || !self.valid(&pins, dir)? {
                return Err(io::Error::other("changed Higgs inputs"));
            }
            Ok(pins)
        }

        pub(super) fn valid(&self, pins: &Pins, dir: &Path) -> io::Result<bool> {
            if !pins.complete(dir)? {
                return Ok(false);
            }
            let (reply, result) = mpsc::channel();
            if self.requests.send(reply).is_err() {
                return Ok(false);
            }
            result.recv().map_err(|_| io::Error::other("Higgs observer stopped"))?
        }

        pub(super) fn unchanged(&self, dir: &Path) -> io::Result<bool> {
            let pins = Pins::open(dir)?;
            Ok(pins.stamps()? == self.inputs && self.valid(&pins, dir)?)
        }
    }
}

#[cfg(unix)]
mod changes {
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    type Inputs = std::collections::BTreeMap<PathBuf, (u64, u64, i64, i64, bool)>;

    pub(super) type Digests = super::InputDigests;

    #[cfg(test)]
    thread_local! {
        pub(super) static COMPARISON_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    fn open_directory(path: &Path) -> io::Result<File> {
        use std::os::unix::fs::OpenOptionsExt;
        File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path)
    }

    #[derive(Debug)]
    pub(super) struct Watch {
        directory: File,
        user: fn(&Path) -> u32,
        pub(super) digests: Digests,
        events: std::sync::Mutex<Option<OwnedFd>>,
        // Unlike inotify, kqueue removes the registration on close.
        _ancestors: Vec<File>,
        #[cfg(target_os = "macos")]
        children: children::Stream,
        inputs: Inputs,
    }

    // EVFILT_VNODE reports only that a directory changed. File-level
    // FSEvents distinguishes a transient sidecar from Finder bookkeeping.
    #[cfg(target_os = "macos")]
    mod children {
        use std::ffi::{c_char, c_void, CStr, CString};
        use std::os::unix::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        use super::{io, Path};

        type Handle = *mut c_void;
        type Callback = unsafe extern "C" fn(Handle, Handle, usize, *const *const c_char, *const u32, *const u64);
        #[repr(C)]
        struct Context {
            version: isize,
            info: Handle,
            retain: unsafe extern "C" fn(Handle) -> Handle,
            release: unsafe extern "C" fn(Handle),
            description: *const c_void,
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFStringCreateWithFileSystemRepresentation(allocator: Handle, path: *const c_char) -> Handle;
            fn CFArrayCreate(allocator: Handle, values: *const Handle, count: isize, callbacks: *const c_void) -> Handle;
            fn CFRelease(object: Handle);
            static kCFTypeArrayCallBacks: u8;
        }
        #[link(name = "CoreServices", kind = "framework")]
        unsafe extern "C" {
            fn FSEventStreamCreate(allocator: Handle, callback: Callback, context: *mut Context,
                paths: Handle, since: u64, latency: f64, flags: u32) -> Handle;
            fn FSEventStreamSetDispatchQueue(stream: Handle, queue: Handle);
            fn FSEventStreamStart(stream: Handle) -> u8;
            fn FSEventStreamFlushSync(stream: Handle);
            fn FSEventStreamStop(stream: Handle);
            fn FSEventStreamInvalidate(stream: Handle);
            fn FSEventStreamRelease(stream: Handle);
            fn dispatch_queue_create(label: *const c_char, attr: Handle) -> Handle;
            fn dispatch_release(queue: Handle);
            fn dispatch_sync_f(queue: Handle, context: Handle, work: unsafe extern "C" fn(Handle));
        }

        unsafe extern "C" fn barrier(_: Handle) {}

        unsafe extern "C" fn retain(info: Handle) -> Handle {
            unsafe { Arc::increment_strong_count(info.cast::<AtomicBool>()) };
            info
        }

        unsafe extern "C" fn release(info: Handle) {
            unsafe { Arc::decrement_strong_count(info.cast::<AtomicBool>()) };
        }

        unsafe extern "C" fn receive(_: Handle, info: Handle, count: usize, paths: *const *const c_char,
                                    flags: *const u32, _: *const u64) {
            let invalid = unsafe { &*info.cast::<AtomicBool>() };
            // MustScanSubDirs, user/kernel drops, wrapped IDs, root changes
            // and volume events cannot establish continuity.
            const LOST: u32 = 0x0f | 0x20 | 0x40 | 0x80;
            for index in 0..count {
                let flag = unsafe { *flags.add(index) };
                let path = unsafe { CStr::from_ptr(*paths.add(index)) };
                let name = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes())).file_name();
                // Delayed creation/metadata events for files still present
                // are covered by the dev/ino/ctime comparison. A removed or
                // renamed input may have disappeared before that comparison.
                const REMOVED_OR_RENAMED: u32 = 0x200 | 0x800;
                if flag & LOST != 0 || (flag & REMOVED_OR_RENAMED != 0
                    && name.is_some_and(|s| super::super::higgs_input(&s.to_string_lossy()))) {
                    invalid.store(true, Ordering::Release);
                    break;
                }
            }
        }

        #[derive(Debug)]
        pub(super) struct Stream {
            handle: Handle,
            queue: Handle,
            invalid: Arc<AtomicBool>,
        }

        // Flush calls are serialized by Watch::events. The dispatch callback
        // owns a separate retained reference and touches only the atomic.
        unsafe impl Send for Stream {}
        unsafe impl Sync for Stream {}

        impl Stream {
            pub(super) fn new(dir: &Path) -> io::Result<Self> {
                let path = CString::new(dir.as_os_str().as_bytes())?;
                let invalid = Arc::new(AtomicBool::new(false));
                let mut context = Context {
                    version: 0, info: Arc::as_ptr(&invalid).cast_mut().cast(),
                    retain, release, description: null(),
                };
                let failure = || io::Error::other("cannot monitor Higgs file events");
                unsafe {
                    let string = CFStringCreateWithFileSystemRepresentation(null_mut(), path.as_ptr());
                    if string.is_null() { return Err(failure()); }
                    let paths = CFArrayCreate(null_mut(), &string, 1, (&raw const kCFTypeArrayCallBacks).cast());
                    CFRelease(string);
                    if paths.is_null() { return Err(failure()); }
                    // SinceNow, NoDefer | WatchRoot | FileEvents; C paths.
                    let handle = FSEventStreamCreate(null_mut(), receive, &mut context, paths, u64::MAX, 0.0, 0x16);
                    CFRelease(paths);
                    if handle.is_null() { return Err(failure()); }
                    let queue = dispatch_queue_create(c"speech.higgs.inputs".as_ptr(), null_mut());
                    if queue.is_null() {
                        FSEventStreamRelease(handle);
                        return Err(failure());
                    }
                    FSEventStreamSetDispatchQueue(handle, queue);
                    if FSEventStreamStart(handle) == 0 {
                        FSEventStreamInvalidate(handle);
                        FSEventStreamRelease(handle);
                        dispatch_release(queue);
                        return Err(failure());
                    }
                    // Drain events queued while attaching, before taking the initial
                    // file stamps. Subsequent directory writes are tracked by kqueue.
                    FSEventStreamFlushSync(handle);
                    dispatch_sync_f(queue, null_mut(), barrier);
                    Ok(Self { handle, queue, invalid })
                }
            }

            pub(super) fn changed(&self) -> bool {
                // NOTE_WRITE arrives synchronously; the pathname notification
                // can still be in transit from fseventsd at that point.
                for delay in [0, 5, 15, 30, 50] {
                    if self.invalid() { return true; }
                    if delay != 0 { std::thread::sleep(std::time::Duration::from_millis(delay)); }
                    unsafe {
                        FSEventStreamFlushSync(self.handle);
                        dispatch_sync_f(self.queue, null_mut(), barrier);
                    }
                }
                self.invalid()
            }

            pub(super) fn invalid(&self) -> bool {
                self.invalid.load(Ordering::Acquire)
            }
        }

        impl Drop for Stream {
            fn drop(&mut self) {
                unsafe {
                    FSEventStreamStop(self.handle);
                    FSEventStreamInvalidate(self.handle);
                    FSEventStreamRelease(self.handle);
                    dispatch_release(self.queue);
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn observe(directory: &File, dir: &Path) -> io::Result<(OwnedFd, Vec<File>)> {
        use std::os::unix::ffi::OsStrExt;
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let events = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut search_only = Vec::new();
        // Moving a parent does not generate IN_MOVE_SELF on its descendants.
        // Do not subscribe to sibling activity in these shared directories.
        for parent in dir.ancestors().skip(1).take_while(|p| p.parent().is_some()) {
            let path = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
            let mask = libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW;
            if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), mask) } < 0 {
                let error = io::Error::last_os_error();
                #[cfg(target_os = "linux")]
                if error.raw_os_error() == Some(libc::EACCES) {
                    use std::os::unix::fs::OpenOptionsExt;
                    // Search permission suffices for O_PATH. Without move
                    // events the loader must never follow this path directly.
                    search_only.push(File::options().read(true)
                        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
                        .open(parent)?);
                    continue;
                }
                return Err(error);
            }
        }
        let path = std::ffi::CString::new(format!("/proc/self/fd/{}", directory.as_raw_fd())).unwrap();
        let mask = libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_ONLYDIR
            | libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO
            | libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_CLOSE_WRITE;
        if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), mask) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // A writer can open a hard link outside the selected directory.
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if super::higgs_input(&entry.file_name().to_string_lossy()) {
                let name = std::ffi::CString::new(entry.path().as_os_str().as_bytes())?;
                let mask = libc::IN_CLOSE_WRITE | libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_DONT_FOLLOW;
                if unsafe { libc::inotify_add_watch(fd, name.as_ptr(), mask) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok((events, search_only))
    }

    // inotify cannot see stores to already-dirty shared pages. A read lease
    // cannot be granted while a writable description (including a mapping)
    // exists. Probe after arming IN_CLOSE_WRITE: a writer between probes
    // must either still be present or have queued its final close.
    #[cfg(target_os = "linux")]
    fn probe_input(path: &Path, user: u32) -> io::Result<(std::fs::Metadata, bool)> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("invalid Higgs input"));
        }
        // Tests can simulate an unprivileged foreign reader without chown.
        #[cfg(test)]
        if user != unsafe { libc::geteuid() } {
            return Ok((metadata, false));
        }
        let fd = file.as_raw_fd();
        // fs-verity cannot be removed or rewritten on the same
        // inode. The observer still checks replacement and removal.
        #[cfg(target_env = "gnu")]
        {
            let mut info = std::mem::MaybeUninit::<libc::statx>::zeroed();
            let result = unsafe {
                libc::statx(fd, c"".as_ptr(), libc::AT_EMPTY_PATH,
                    libc::STATX_BASIC_STATS, info.as_mut_ptr())
            };
            if result == 0 {
                let info = unsafe { info.assume_init() };
                const STATX_ATTR_VERITY: u64 = 0x0010_0000;
                if info.stx_attributes_mask & info.stx_attributes & STATX_ATTR_VERITY != 0 {
                    return Ok((metadata, true));
                }
            }
        }
        // F_SETSIG: never deliver the default terminating SIGIO if another
        // process requests a conflicting open during this short probe.
        const SETSIG: libc::c_int = 10;
        const SETLEASE: libc::c_int = 1024;
        if unsafe { libc::fcntl(fd, SETSIG, libc::SIGURG) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, SETLEASE, libc::F_RDLCK as libc::c_int) } < 0 {
            let error = io::Error::last_os_error();
            // A foreign file may still support leases (CAP_LEASE). Do not
            // confuse an incompatible writer with lack of permission.
            if metadata.uid() != user && matches!(error.raw_os_error(), Some(libc::EPERM | libc::EACCES)) {
                return Ok((metadata, false));
            }
            return Err(error);
        }
        Ok((file.metadata()?, true))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn input_metadata(path: &Path, user: u32) -> io::Result<std::fs::Metadata> {
        probe_input(path, user).map(|(metadata, _)| metadata)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn input_event(queue: &OwnedFd) -> io::Result<bool> {
        let mut buffer = [0u8; 4096];
        let header = std::mem::size_of::<libc::inotify_event>();
        loop {
            let count = unsafe { libc::read(queue.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
            if count < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock => return Ok(false),
                    io::ErrorKind::Interrupted => continue,
                    _ => return Err(error),
                }
            }
            if count == 0 {
                return Ok(true);
            }
            let mut bytes = &buffer[..count as usize];
            while !bytes.is_empty() {
                if bytes.len() < header {
                    return Ok(true);
                }
                // The kernel pads each counted name with NUL bytes. Events
                // without names include directory moves and queue overflow.
                let event = unsafe { bytes.as_ptr().cast::<libc::inotify_event>().read_unaligned() };
                let len = event.len as usize;
                bytes = &bytes[header..];
                if len == 0 || len > bytes.len() {
                    return Ok(true);
                }
                let (name, rest) = bytes.split_at(len);
                let end = name.iter().position(|&byte| byte == 0).unwrap_or(len);
                if super::higgs_input(&String::from_utf8_lossy(&name[..end])) {
                    return Ok(true);
                }
                bytes = rest;
            }
        }
    }

    #[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
    fn observe(directory: &File, dir: &Path) -> io::Result<(OwnedFd, Vec<File>)> {
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let events = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.filter = libc::EVFILT_VNODE;
        change.flags = libc::EV_ADD | libc::EV_ENABLE | libc::EV_CLEAR;
        change.fflags = libc::NOTE_RENAME | libc::NOTE_DELETE | libc::NOTE_REVOKE;
        let mut ancestors = Vec::new();
        for parent in dir.ancestors().skip(1).take_while(|p| p.parent().is_some()) {
            let handle = open_directory(parent)?;
            change.ident = handle.as_raw_fd() as _;
            if unsafe { libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
                return Err(io::Error::last_os_error());
            }
            ancestors.push(handle);
        }
        change.ident = directory.as_raw_fd() as _;
        change.fflags = change.fflags | libc::NOTE_WRITE;
        if unsafe { libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((events, ancestors))
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple", target_os = "freebsd",
        target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")))]
    fn observe(_: &File, _: &Path) -> io::Result<(OwnedFd, Vec<File>)> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "cannot observe Higgs directory moves"))
    }

    impl Watch {
        pub(super) fn new(dir: &Path) -> std::io::Result<Self> {
            Self::for_user(dir, |_| unsafe { libc::geteuid() })
        }

        pub(super) fn for_user(dir: &Path, user: fn(&Path) -> u32) -> std::io::Result<Self> {
            let directory = open_directory(dir)?;
            let (events, ancestors) = observe(&directory, dir)?;
            Ok(Self {
                directory, events: std::sync::Mutex::new(Some(events)),
                user,
                digests: Default::default(),
                _ancestors: ancestors,
                #[cfg(target_os = "macos")]
                children: children::Stream::new(dir)?,
                inputs: Self::inputs(dir, user)?,
            })
        }

        pub(super) fn needs_snapshot(&self) -> bool {
            !self._ancestors.is_empty() || self.shared_inputs()
        }

        pub(super) fn shared_inputs(&self) -> bool {
            self.inputs.values().any(|stamp| !stamp.4)
        }

        #[cfg(target_os = "linux")]
        pub(super) fn protected_weights(&self) -> bool {
            self.inputs.iter().any(|(path, stamp)| stamp.4
                && path.extension().and_then(|ext| ext.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("gguf")))
        }

        #[cfg(target_os = "linux")]
        pub(super) fn pinned_path(&self) -> PathBuf {
            PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
        }

        // Only mutable, unleaseable inputs require a content comparison.
        // The private copy's digests were recorded during the original copy.
        pub(super) fn matches_shared(&self, digests: &Digests) -> io::Result<bool> {
            use std::io::Read;
            use std::os::unix::fs::OpenOptionsExt;
            let open = |path: &Path| {
                File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
            };
            let mut source = vec![0; 256 * 1024];
            for (path, stamp) in &self.inputs {
                if stamp.4 {
                    continue;
                }
                let Some(&(length, expected)) = path.file_name().and_then(|n| n.to_str())
                    .and_then(|name| digests.get(name)) else { return Ok(false) };
                let mut original = open(path)?;
                let metadata = original.metadata()?;
                if !metadata.is_file() || metadata.len() != length {
                    return Ok(false);
                }
                let mut hash = blake3::Hasher::new();
                let mut remaining = length;
                while remaining != 0 {
                    let n = remaining.min(source.len() as u64) as usize;
                    original.read_exact(&mut source[..n])?;
                    #[cfg(test)]
                    COMPARISON_BYTES.set(COMPARISON_BYTES.get() + n as u64);
                    hash.update(&source[..n]);
                    remaining -= n as u64;
                }
                if hash.finalize() != expected {
                    return Ok(false);
                }
            }
            Ok(true)
        }

        #[cfg(target_os = "linux")]
        pub(super) fn loader_directory(&self, dir: &Path) -> PathBuf {
            if self._ancestors.is_empty() {
                return dir.to_owned();
            }
            // The server is a separate process; /proc/self would address
            // its descriptors instead of the resident's pinned directory.
            PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), self.directory.as_raw_fd()))
        }

        fn inputs(dir: &Path, _user: fn(&Path) -> u32) -> io::Result<Inputs> {
            let mut stamps = std::collections::BTreeMap::new();
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                if !super::higgs_input(&entry.file_name().to_string_lossy()) {
                    continue;
                }
                #[cfg(target_os = "linux")]
                let (meta, protected) = probe_input(&entry.path(), _user(&entry.path()))?;
                #[cfg(not(target_os = "linux"))]
                let (meta, protected) = (entry.metadata()?, false);
                stamps.insert(entry.path(), (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec(), protected));
            }
            Ok(stamps)
        }

        pub(super) fn unchanged(&self, dir: &Path) -> std::io::Result<bool> {
            let original = self.directory.metadata()?;
            let current = std::fs::metadata(dir)?;
            if (original.dev(), original.ino()) != (current.dev(), current.ino()) || self.inputs != Self::inputs(dir, self.user)? {
                return Ok(false);
            }
            // A move or an observation failure permanently invalidates this
            // observer, even if the original directory has already returned.
            let mut events = self.events.lock().map_err(|_| io::Error::other("Higgs observer poisoned"))?;
            let Some(queue) = events.take() else { return Ok(false) };
            // On macOS FSEvents may report earlier writes to an existing
            // model after subscription. The stamps above cover in-place edits;
            // consult path events for directory mutations signalled by kqueue.
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let changed = input_event(&queue)?;
            #[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
            let changed = loop {
                let timeout = libc::timespec { tv_sec: 0, tv_nsec: 0 };
                let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
                let count = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, event.as_mut_ptr(), 1, &timeout) };
                if count < 0 {
                    return Err(io::Error::last_os_error());
                }
                if count == 0 {
                    break false;
                } else {
                    let event = unsafe { event.assume_init() };
                    if event.flags & libc::EV_ERROR != 0 || event.fflags & !libc::NOTE_WRITE != 0 {
                        break true;
                    }
                    #[cfg(target_os = "macos")]
                    if self.children.changed() {
                        break true;
                    }
                    #[cfg(not(target_os = "macos"))]
                    if super::HIGGS_SIDECARS.iter().any(|name| !self.inputs.contains_key(&dir.join(name))) {
                        break true;
                    }
                }
            };
            #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple", target_os = "freebsd",
                target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")))]
            let changed = true;
            if !changed {
                *events = Some(queue);
            }
            Ok(!changed)
        }
    }
}

type InputDigests = std::collections::BTreeMap<String, (u64, blake3::Hash)>;

// Keep the framing of custom_higgs::higgs_source for both the observed
// source and the private loader copy. Never reopen the selection alias.
fn digest_inputs(
    dir: &Path, name: &str, copy: Option<&Path>, per_file: bool,
) -> std::io::Result<(blake3::Hash, InputDigests)> {
    use std::io::{Read, Write};
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    let mut digests = std::collections::BTreeMap::new();
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut sidecars = HIGGS_SIDECARS;
    sidecars.sort_unstable();
    for file in std::iter::once(name).chain(sidecars) {
        let mut options = std::fs::File::options();
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        #[cfg(windows)]
        options.share_mode(1).custom_flags(0x00200000);
        let mut src = match options.read(true).open(dir.join(file)) {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && file != name => continue,
            Err(e) => return Err(e),
        };
        let meta = src.metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("invalid Higgs input"));
        }
        let mut dst = copy.map(|dest| {
            let mut options = std::fs::File::options();
            #[cfg(unix)]
            options.mode(0o400);
            options.write(true).create_new(true).open(dest.join(file))
        }).transpose()?;
        hash.update(&(file.len() as u64).to_le_bytes());
        hash.update(file.as_bytes());
        hash.update(&meta.len().to_le_bytes());
        let mut left = meta.len();
        let mut input = blake3::Hasher::new();
        while left > 0 {
            let size = left.min(buffer.len() as u64) as usize;
            src.read_exact(&mut buffer[..size])?;
            if let Some(dst) = &mut dst {
                dst.write_all(&buffer[..size])?;
            }
            hash.update(&buffer[..size]);
            if per_file { input.update(&buffer[..size]); }
            left -= size as u64;
        }
        if per_file { digests.insert(file.to_owned(), (meta.len(), input.finalize())); }
    }
    Ok((hash.finalize(), digests))
}

#[derive(Debug)]
pub(super) struct HiggsWatch {
    dir: PathBuf,
    watch: changes::Watch,
    #[cfg(unix)]
    verified: std::sync::OnceLock<(String, changes::Digests)>,
}

impl HiggsWatch {
    pub(super) fn physical_dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn read_source(&self, selected: &Path) -> Result<(PathBuf, String), String> {
        let changed = || t!("render-model-changed");
        let missing = || t!("render-higgs-model-custom-missing", path = selected.display().to_string());
        #[cfg(target_os = "linux")]
        let physical = self.watch.pinned_path();
        #[cfg(not(target_os = "linux"))]
        let physical = self.dir.clone();
        let value = physical.to_str().ok_or_else(missing)?;
        #[cfg(windows)]
        let value = value.strip_prefix(r"\\?\").unwrap_or(value);
        if Path::new(value).canonicalize().map_err(|_| changed())? != self.dir {
            return Err(changed());
        }
        let settings = serde_json::json!({ "higgs_model": value });
        if crate::engines::models::custom_higgs::status(&settings).is_some() {
            return Err(missing());
        }
        let mut name = None;
        for entry in std::fs::read_dir(&physical).map_err(|_| missing())? {
            let path = entry.map_err(|_| missing())?.path();
            if path.extension().and_then(|ext| ext.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("gguf")) {
                let file = path.file_name().and_then(|file| file.to_str()).ok_or_else(missing)?;
                if name.replace(file.to_owned()).is_some() {
                    return Err(changed());
                }
            }
        }
        let name = name.ok_or_else(missing)?;
        let (digest, _inputs) = digest_inputs(&physical, &name, None, !self.can_reuse_digest())
            .map_err(|_| missing())?;
        let version = format!("custom-{digest}");
        if !self.matches_input_directory(selected)? {
            return Err(changed());
        }
        #[cfg(unix)]
        if self.watch.shared_inputs() {
            let evidence = self.verified.get_or_init(|| (version.clone(), _inputs));
            if evidence.0 != version || !self.watch.matches_shared(&evidence.1).map_err(|_| changed())? {
                return Err(changed());
            }
        }
        Ok((selected.join(name), version))
    }

    pub(super) fn retain_key(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.watch.shared_inputs() {
            return self.watch.protected_weights() && self.verified.get().is_some();
        }
        true
    }

    pub(super) fn key_matches(&self, directory: &Path, _version: &str) -> Result<bool, String> {
        if !self.matches_input_directory(directory)? {
            return Ok(false);
        }
        #[cfg(unix)]
        if let Some((version, digests)) = self.verified.get() {
            return Ok(version == _version && self.watch.matches_shared(digests).map_err(|_| t!("render-model-changed"))?
                && self.matches_input_directory(directory)?);
        }
        Ok(self.can_reuse_digest())
    }

    pub(super) fn inherit_evidence(&self, _previous: &Self) {
        #[cfg(unix)]
        if let Some(evidence) = _previous.verified.get() {
            self.verified.get_or_init(|| evidence.clone());
        }
    }

    #[cfg(unix)]
    fn bind_inputs(&self, model: &Model, private: &Self) {
        // The resident's copy was hashed with exactly this model's
        // aggregate version. Keep evidence, not the resident or its files.
        if self.watch.shared_inputs() {
            if let Some(version) = model.higgs_entry().1 {
                self.verified.get_or_init(|| (version.to_owned(), private.watch.digests.clone()));
            }
        }
    }

    pub(super) fn can_check_version(&self) -> bool {
        #[cfg(unix)]
        if self.verified.get().is_some() {
            return true;
        }
        self.can_reuse_digest()
    }

    pub(super) fn can_reuse_digest(&self) -> bool {
        #[cfg(unix)]
        if self.watch.shared_inputs() {
            return false;
        }
        true
    }

    #[cfg(windows)]
    pub(super) fn pin(&self) -> Result<changes::Pins, String> {
        self.watch.pin(&self.dir).map_err(|_| t!("render-model-changed"))
    }

    pub(super) fn new(path: &Path) -> Result<Arc<Self>, String> {
        let dir = path.canonicalize().map_err(|_| t!("render-model-changed"))?;
        let watch = changes::Watch::new(&dir).map_err(|_| t!("render-model-changed"))?;
        Ok(Arc::new(Self {
            dir, watch,
            #[cfg(unix)]
            verified: Default::default(),
        }))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn mixed_fixture(path: &Path) -> Result<Arc<Self>, String> {
        let dir = path.canonicalize().map_err(|e| e.to_string())?;
        let watch = changes::Watch::for_user(&dir, |path| {
            let uid = unsafe { libc::geteuid() };
            if path.ends_with("chat_template.jinja") { uid.wrapping_add(1) } else { uid }
        }).map_err(|e| e.to_string())?;
        Ok(Arc::new(Self { dir, watch, verified: Default::default() }))
    }

    #[cfg(all(test, unix))]
    pub(super) fn shared_fixture(path: &Path) -> Result<Arc<Self>, String> {
        let dir = path.canonicalize().map_err(|e| e.to_string())?;
        let watch = changes::Watch::for_user(&dir, |_| unsafe { libc::geteuid() }.wrapping_add(1))
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(Self { dir, watch, verified: Default::default() }))
    }

    pub(super) fn unchanged(&self, model: &Model) -> Result<bool, String> {
        // A verified private copy proves what the loader reads, not what
        // the user still has selected. Dirty MAP_SHARED stores can be silent.
        if !self.can_reuse_digest() {
            #[cfg(unix)]
            if !self.observed_unchanged(model)? {
                return Ok(false);
            }
            #[cfg(unix)]
            if let Some((version, digests)) = self.verified.get() {
                if model.higgs_entry().1 != Some(version.as_str())
                    || !self.watch.matches_shared(digests).map_err(|_| t!("render-model-changed"))?
                {
                    return Ok(false);
                }
            } else {
                model.check()?;
            }
        }
        self.observed_unchanged(model)
    }

    pub(super) fn observed_unchanged(&self, model: &Model) -> Result<bool, String> {
        if !model.matches_directory(&self.dir)? {
            return Ok(false);
        }
        self.watch.unchanged(&self.dir).map_err(|_| t!("render-model-changed"))
    }

    pub(super) fn matches_input_directory(&self, directory: &Path) -> Result<bool, String> {
        Ok(directory.canonicalize().map_err(|_| t!("render-model-changed"))? == self.dir
            && self.watch.unchanged(&self.dir).map_err(|_| t!("render-model-changed"))?)
    }
}

// Only the Higgs entry on this particular process is suspect. Other clients
// continue using it while Higgs waits for a confirmed unload.
struct DirtyHiggs<S>(Mutex<Vec<std::sync::Weak<S>>>);

impl<S> DirtyHiggs<S> {
    fn clear(
        &self, server: &Arc<S>, _held: &MutexGuard<'_, ()>, invalidate: bool,
        unload: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let target = Arc::downgrade(server);
        let mut entries = self.0.lock().unwrap_or_else(|p| p.into_inner());
        entries.retain(|entry| entry.strong_count() != 0);
        if !entries.iter().any(|entry| entry.ptr_eq(&target)) {
            if !invalidate {
                return Ok(());
            }
            entries.push(target.clone());
        }
        drop(entries);
        unload()?;
        self.0.lock().unwrap_or_else(|p| p.into_inner()).retain(|entry| !entry.ptr_eq(&target));
        Ok(())
    }
}

static DIRTY_HIGGS: DirtyHiggs<Server> = DirtyHiggs(Mutex::new(Vec::new()));

pub(super) struct HiggsRender<S = Server> {
    session: Mutex<Option<(std::sync::Weak<S>, Arc<HiggsWatch>)>>,
    private_inputs: Option<Arc<HiggsWatch>>,
    #[cfg(unix)]
    confirmed: AtomicBool,
}

impl<S> HiggsRender<S> {
    fn bound(server: &Arc<S>, watch: Arc<HiggsWatch>) -> Self {
        Self { session: Mutex::new(Some((Arc::downgrade(server), watch))), ..Self::default() }
    }

    fn stream<T>(
        &self, model: &Model, server: &Arc<S>, _held: &MutexGuard<'_, ()>,
        send: impl FnOnce(&mut dyn FnMut(&[f32]) -> Flow) -> T,
        receive: &mut dyn FnMut(&[f32]) -> Flow, reset: impl FnOnce(&S, &str),
    ) -> Result<T, String> {
        let version = model.higgs_entry().1;
        if version.is_none() {
            model.check_selection()?;
            return Ok(send(receive));
        }
        let mut session = self.session.lock().unwrap_or_else(|p| p.into_inner());
        let Some((previous, watch)) = session.as_ref() else {
            return Err(t!("render-model-changed"));
        };
        #[cfg(windows)]
        let pins = watch.pin()?;
        #[cfg(windows)]
        let valid = |_: bool| {
            Ok::<_, String>(model.matches_directory(&watch.dir)?
                && watch.watch.valid(&pins, &watch.dir).map_err(|_| t!("render-model-changed"))?)
        };
        #[cfg(unix)]
        let valid = |boundary: bool| {
            if let Some(private) = &self.private_inputs {
                if !private.matches_input_directory(&private.dir)? {
                    return Ok(false);
                }
                if boundary && !watch.can_reuse_digest() {
                    if !self.confirmed.load(Ordering::Relaxed) && !watch.can_check_version() {
                        model.check()?;
                        self.confirmed.store(true, Ordering::Relaxed);
                    } else if !watch.watch.matches_shared(&private.watch.digests).map_err(|_| t!("render-model-changed"))?
                        || !private.matches_input_directory(&private.dir)?
                    {
                        return Ok(false);
                    }
                }
            } else {
                #[cfg(target_os = "linux")]
                if watch.watch.needs_snapshot() {
                    return Ok(false);
                }
                #[cfg(not(target_os = "linux"))]
                if boundary {
                    return watch.unchanged(model);
                }
            }
            watch.observed_unchanged(model)
        };
        if !previous.ptr_eq(&Arc::downgrade(server)) {
            return Err(t!("render-model-changed"));
        }
        // Restoration before the first callback must not mask a stale
        // source at dispatch. The session lock serializes both checks.
        model.check_selection()?;
        let ready = valid(true);
        if !matches!(ready, Ok(true)) {
            *session = None;
            ready?;
            return Err(t!("render-model-changed"));
        }
        // The server first reads the weights inside speech_stream. Even a
        // restored digest cannot prove which bytes it loaded in the meantime.
        let mut invalid = false;
        let mut first = true;
        model.check_selection()?;
        let result = send(&mut |samples| {
            if invalid || !matches!(valid(first), Ok(true)) {
                invalid = true;
                return Flow::Stop;
            }
            first = false;
            receive(samples)
        });
        if invalid || !matches!(valid(first), Ok(true)) {
            *session = None;
            reset(server, &higgs_id(version));
            return Err(t!("render-model-changed"));
        }
        Ok(result)
    }
}

impl<S> Default for HiggsRender<S> {
    fn default() -> Self {
        Self {
            session: Mutex::new(None), private_inputs: None,
            #[cfg(unix)]
            confirmed: AtomicBool::new(false),
        }
    }
}

fn open_higgs<S>(
    repo: &Path, root: &Path, expected: &Model, _held: &MutexGuard<'_, ()>,
    get: impl FnOnce(&Path, ServerConfig, Build, &str) -> Result<Arc<S>, String>,
) -> Result<Arc<S>, String> {
    let entry = expected.higgs_entry();
    #[cfg(windows)]
    let protected = if entry.1.is_some() {
        let dir = entry.0.parent().ok_or_else(|| t!("render-model-changed"))?;
        let watch = HiggsWatch::new(dir)?;
        let pins = watch.pin()?;
        Some((watch, pins))
    } else {
        None
    };
    expected.check()?;
    let config = config(repo, catalogue(root, Some(entry)), expected.build());
    let server = get(repo, config, expected.build(), &higgs_id(entry.1))?;
    #[cfg(windows)]
    if let Some((watch, _pins)) = &protected {
        if !watch.unchanged(expected)? {
            return Err(t!("render-model-changed"));
        }
    }
    expected.check_selection()?;
    Ok(server)
}

impl<S> SpeechServer<S, Model> {
    fn refresh_higgs(
        &self, held: &MutexGuard<'_, ()>, stop: &AtomicBool,
        render: Option<&HiggsRender<S>>, running: Option<Arc<S>>,
        get: impl FnOnce(&Path, ServerConfig, Build, &str) -> Result<Arc<S>, String>,
    ) -> Result<Arc<S>, String> {
        if stop.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        let (path, version) = self.model.higgs_entry();
        let mut session = render.filter(|_| version.is_some())
            .map(|render| render.session.lock().unwrap_or_else(|p| p.into_inner()));
        let mut pending = None;
        if let Some(slot) = session.as_mut() {
            if let Some((_, watch)) = slot.as_ref() {
                // Reconnect goes through open_higgs and its full model
                // check. A warm request checks content at first delivery.
                let current = watch.observed_unchanged(&self.model);
                if !matches!(current, Ok(true)) {
                    **slot = None;
                    current?;
                    return Err(t!("render-model-changed"));
                }
            }
            if let (Some((previous, _)), Some(live)) = (slot.as_ref(), running) {
                if previous.ptr_eq(&Arc::downgrade(&live)) && Arc::ptr_eq(&self.current(), &live) {
                    self.model.check_selection()?;
                    return Ok(live);
                }
            }
            **slot = None;
            pending = Some(HiggsWatch::new(path.parent().ok_or_else(|| t!("render-model-changed"))?)?);
        }
        let server = open_higgs(&self.repo_root, &self.models_root, &self.model, held, get)?;
        if let (Some(mut slot), Some(watch)) = (session, pending) {
            if !watch.observed_unchanged(&self.model)? {
                return Err(t!("render-model-changed"));
            }
            *slot = Some((Arc::downgrade(&server), watch));
        }
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = server.clone();
        Ok(server)
    }

    fn higgs_session(&self) -> (Arc<S>, String) {
        (self.current(), higgs_id(self.model.higgs_entry().1))
    }
}

struct HiggsInputs {
    path: PathBuf,
    watch: Option<Arc<HiggsWatch>>,
    #[cfg(unix)]
    _snapshot: Option<(tempfile::TempDir, std::fs::File)>,
}

impl HiggsInputs {
    // HOST is static: process exit releases flock even if TempDir never
    // drops. Only reclaim marked directories whose creator no longer
    // holds the directory lock, including partially written snapshots.
    #[cfg(unix)]
    fn reclaim(cache: &Path) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let entries = match std::fs::read_dir(cache) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_name().as_encoded_bytes().starts_with(b"higgs-inputs-") {
                continue;
            }
            let path = entry.path();
            let directory = match std::fs::File::options().read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path)
            {
                Ok(file) => file,
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::EACCES)) => continue,
                Err(e) => return Err(e),
            };
            let held = directory.metadata()?;
            if held.uid() != unsafe { libc::geteuid() } || held.mode() & 0o077 != 0 {
                continue;
            }
            if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::WouldBlock {
                    continue;
                }
                return Err(error);
            }
            let marker = path.join(".speech-higgs-snapshot");
            if !marker.is_file() {
                continue;
            }
            let current = std::fs::symlink_metadata(&path)?;
            if current.dev() == held.dev() && current.ino() == held.ino() {
                std::fs::remove_dir_all(path)?;
            }
        }
        Ok(())
    }

    fn prepare(repo: &Path, model: &Model) -> Result<Self, String> {
        #[cfg(unix)]
        if let Err(error) = Self::reclaim(&repo.join("temp")) {
            tracing::warn!("cannot reclaim abandoned Higgs inputs: {error}");
        }
        let (path, version) = model.higgs_entry();
        #[cfg(unix)]
        if let Some(version) = version {
            let dir = path.parent().ok_or_else(|| t!("render-model-changed"))?;
            let watch = HiggsWatch::new(dir)?;
            if watch.watch.needs_snapshot() {
                let inputs = Self::snapshot(repo, path, version)?;
                if !watch.observed_unchanged(model)? {
                    return Err(t!("render-model-changed"));
                }
                return Ok(inputs);
            }
        }
        #[cfg(not(unix))]
        let _ = (repo, version);
        Ok(Self {
            path: path.into(),
            watch: None,
            #[cfg(unix)]
            _snapshot: None,
        })
    }

    // Lease-free shared inputs may have an existing writable mapping. Copy
    // once per resident and verify the exact bytes going to the lazy loader
    // using the same name/length framing and ordering as higgs_source.
    #[cfg(unix)]
    fn snapshot(repo: &Path, path: &Path, version: &str) -> Result<Self, String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::PermissionsExt;
        let name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| t!("render-model-changed"))?;
        let dir = path.parent().ok_or_else(|| t!("render-model-changed"))?;
        let copy = || -> std::io::Result<_> {
            let cache = repo.join("temp");
            std::fs::create_dir_all(&cache)?;
            let snapshot = tempfile::Builder::new().prefix("higgs-inputs-").tempdir_in(cache)?;
            std::fs::set_permissions(snapshot.path(), std::fs::Permissions::from_mode(0o700))?;
            let lock = std::fs::File::open(snapshot.path())?;
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            std::fs::File::create_new(snapshot.path().join(".speech-higgs-snapshot"))?;
            let (hash, digests) = digest_inputs(dir, name, Some(snapshot.path()), true)?;
            Ok((snapshot, lock, hash, digests))
        };
        let (snapshot, lock, digest, digests) = copy().map_err(|e| format!("Higgs: {e}"))?;
        if version != format!("custom-{digest}") {
            return Err(t!("render-model-changed"));
        }
        let mut watch = HiggsWatch::new(snapshot.path())?;
        Arc::get_mut(&mut watch).expect("new Higgs snapshot").watch.digests = digests;
        #[cfg(target_os = "linux")]
        let path = watch.watch.loader_directory(&watch.dir).join(name);
        #[cfg(not(target_os = "linux"))]
        let path = watch.dir.join(name);
        Ok(Self { path, watch: Some(watch), _snapshot: Some((snapshot, lock)) })
    }

    fn configure(&self, mut config: ServerConfig, id: &str) -> Result<ServerConfig, String> {
        if let Some(watch) = &self.watch {
            if !watch.matches_input_directory(self.path.parent().ok_or_else(|| t!("render-model-changed"))?)? {
                return Err(t!("render-model-changed"));
            }
        }
        let entry = config.models.iter_mut().find(|entry| entry.id == id).ok_or_else(|| t!("render-model-changed"))?;
        entry.path.clone_from(&self.path);
        Ok(config)
    }
}

/// Higgs Audio v3 on the server; dropping it frees its memory there.
pub struct Higgs {
    connection: SpeechServer<Server, Model>,
    inputs: HiggsInputs,
    rate: u32,
    cancel: AtomicBool,
}

/// `src` as Higgs's codec takes a reference (`media::ref_for_higgs`), a quiet one raised to speech level, kept in the
/// studio's own cache under `cache`, by the source's path, size and time: never beside the source (a library folder, a
/// project, a neighbour's file). The key carries the level, so a reference cached at another level is made anew.
pub(crate) fn prepared_reference(cache: &Path, src: &Path) -> Result<PathBuf, String> {
    let input = crate::voices::RenderInput::open(src)?;
    let revision = crate::voices::audio_revision(src)?;
    let key = blake3::hash(format!("higgs-v2|{}|{revision}|{REF_LEVEL_RMS}", src.display()).as_bytes()).to_hex();
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let dst = cache.join(format!("{key}.wav"));
    static VERIFIED: std::sync::Mutex<std::collections::VecDeque<(PathBuf, String)>> =
        std::sync::Mutex::new(std::collections::VecDeque::new());
    let mut verified = VERIFIED.lock().map_err(|e| e.to_string())?;
    if let Some(index) = verified.iter().position(|(path, _)| path == &dst) {
        let entry = verified.remove(index).expect("known reference");
        if dst.try_exists().map_err(|e| e.to_string())? && crate::voices::audio_revision(&dst)? == entry.1 {
            input.verify(src)?;
            verified.push_front(entry);
            return Ok(dst);
        }
    }
    let stage = tempfile::tempdir_in(cache).map_err(|e| e.to_string())?;
    let shaped = stage.path().join("shaped.wav");
    crate::audio::media::ref_for_higgs(src, &shaped)?;
    let (mut x, sr) = crate::audio::wavio::read_mono_f32(&shaped)?;
    raise_quiet_reference(&mut x);
    input.verify(src)?;
    let bytes = crate::audio::wavio::encode_wav(&x, sr as i32, 1);
    let digest = blake3::hash(&bytes).to_hex().to_string();
    if !dst.try_exists().map_err(|e| e.to_string())? || crate::voices::audio_revision(&dst)? != digest {
        dub_core::atomic::write(&dst, &bytes).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    verified.push_front((dst.clone(), digest));
    verified.truncate(128);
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

fn higgs_phrase(
    speaking: MutexGuard<'_, ()>, cancel: &AtomicBool, piece: &mut dyn FnMut(&[f32]),
    aloud: bool, rewind: &dyn Fn(),
    mut send: impl FnMut(&MutexGuard<'_, ()>, bool, &mut dyn FnMut(&[f32]) -> Flow)
        -> Result<Result<usize, AcppError>, String>,
) -> Result<Vec<f32>, String> {
    const ATTEMPTS: usize = 3;
    let mut all = Vec::new();
    let mut attempt = 0;
    loop {
        tts_host::remaining(SPEECH_STALL)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        attempt += 1;
        let answer = send(&speaking, attempt == 1, &mut |samples| {
            if cancel.load(Ordering::SeqCst) || tts_host::remaining(SPEECH_STALL).is_err() {
                return Flow::Stop;
            }
            if !samples.is_empty() {
                piece(samples);
                all.extend_from_slice(samples);
            }
            Flow::Continue
        })?;
        if let Err(error) = &answer {
            if all.is_empty() && !matches!(error, AcppError::Cancelled)
                && !tts_host::single_shot() && attempt < ATTEMPTS
            {
                tracing::warn!("audiocpp_server dropped the phrase before its first piece ({error}); attempt {attempt} of {ATTEMPTS}");
                continue;
            }
        }
        let rollback = !aloud && !all.is_empty();
        let result = complete_higgs_stream(answer, all, cancel);
        if rollback && result.is_err() {
            rewind();
        }
        return result;
    }
}

fn complete_higgs_stream(
    answer: Result<usize, AcppError>, samples: Vec<f32>, cancel: &AtomicBool,
) -> Result<Vec<f32>, String> {
    tts_host::remaining(SPEECH_STALL)?;
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    let count = answer.map_err(|e| localize(&e))?;
    if samples.is_empty() || count != samples.len() {
        return Err("Higgs: empty or incomplete speech stream".into());
    }
    Ok(samples)
}

impl Higgs {
    /// On the build of the voicing device chosen in the settings (`tts_backend`, else `local_backend`; «auto» — see
    /// [`build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Higgs, String> {
        Self::load_expected(repo_root, models_root, Model::selected_higgs(models_root)?)
    }

    pub(super) fn load_expected(repo_root: &Path, models_root: &Path, model: Model) -> Result<Higgs, String> {
        let build = model.build();
        let inputs = HiggsInputs::prepare(repo_root, &model)?;
        let (server, rate) = {
            let snapshot = audio_snapshot(repo_root)?;
            let job = crate::jobs::current();
            let fallback = AtomicBool::new(false);
            let stop = job.as_ref().and_then(|j| j.probe_stop()).unwrap_or(&fallback);
            let (held, call) = placement::acquire(&config(repo_root, Vec::new(), build), HIGGS, &snapshot, stop)?;
            let server = open_higgs(repo_root, models_root, &model, &held, |repo, config, build, id| {
                launch_bound(repo, inputs.configure(config, id)?, build, id, &snapshot, None, Some(&call))
            })?;
            let rate = server.speech_rate(&higgs_id(model.higgs_entry().1)).map_err(|e| localize(&e))?;
            (server, rate)
        };
        let connection = SpeechServer {
            repo_root: repo_root.to_owned(),
            models_root: models_root.to_owned(),
            build,
            model,
            current: Mutex::new(server),
        };
        prune_higgs_cache(&reference_cache(repo_root), HIGGS_CACHE_KEEPS);
        Ok(Higgs { connection, inputs, rate, cancel: AtomicBool::new(false) })
    }

    pub(super) fn server_path(&self, model: &Model) -> Result<&Path, String> {
        if model != &self.connection.model {
            return Err(t!("render-model-changed"));
        }
        Ok(&self.inputs.path)
    }

    pub(super) fn server(&self) -> Arc<Server> {
        self.connection.current()
    }

    pub(super) fn bound_render(&self, watch: Arc<HiggsWatch>) -> HiggsRender {
        #[cfg(unix)]
        if let Some(private) = &self.inputs.watch {
            watch.bind_inputs(&self.connection.model, private);
        }
        HiggsRender { private_inputs: self.inputs.watch.clone(), ..HiggsRender::bound(&self.server(), watch) }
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
    /// model speaks in its own voice. Only a drop before the first piece permits a retry.
    pub(super) fn speak(&self, text: &str, reference: Option<&Path>, reference_text: Option<&str>, options: Map<String, Value>, piece: &mut dyn FnMut(&[f32]), aloud: bool, rewind: &dyn Fn(), render: Option<&HiggsRender>, language: Option<&str>) -> Result<Vec<f32>, String> {
        self.cancel.store(false, Ordering::SeqCst);
        // A cancel that arrives while the gate is held by someone else must not be thrown away when the gate opens.
        let snapshot = audio_snapshot(&self.connection.repo_root)?;
        let (speaking, call) = placement::acquire(
            &config(&self.connection.repo_root, Vec::new(), self.connection.build), HIGGS, &snapshot, &self.cancel)?;
        tts_host::admitted()?;
        let reference = reference.map(|r| prepared_reference(&reference_cache(&self.connection.repo_root), r)).transpose()?;
        let req = SpeechRequest {
            model: higgs_id(self.connection.model.higgs_entry().1),
            input: text.to_string(),
            voice_ref: reference.map(VoiceRef::Path),
            reference_text: reference_text.filter(|t| !t.trim().is_empty()).map(str::to_string),
            language: language.map(str::to_owned),
            options,
            stall: SPEECH_STALL,
        };
        let standalone = HiggsRender { private_inputs: self.inputs.watch.clone(), ..HiggsRender::default() };
        let operation = render.unwrap_or(&standalone);
        higgs_phrase(speaking, &self.cancel, piece, aloud, rewind, |speaking, first, receive| {
            let running = if first && render.is_some() && !call.targeted() {
                acpp_server::SERVERS.running(self.backend()).filter(|server| server.alive())
            } else {
                None
            };
            let server = self.connection.refresh_higgs(speaking, &self.cancel, Some(operation), running, |repo, config, build, id| {
                launch_bound(repo, self.inputs.configure(config, id)?, build, id, &snapshot, None, Some(&call))
            })?;
            if self.cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.into());
            }
            let unload = || unload_under_gate(&server, &[req.model.as_str()]);
            DIRTY_HIGGS.clear(&server, speaking, false, unload)?;
            speech_session(&server, &req.model)?;
            operation.stream(&self.connection.model, &server, speaking,
                |receive| {
                    // The watchdog may have fired while validating mapped inputs.
                    if self.cancel.load(Ordering::SeqCst) {
                        return Err(AcppError::Cancelled);
                    }
                    let mut request = req.clone();
                    request.stall = tts_host::remaining(SPEECH_STALL).map_err(|_| AcppError::Cancelled)?;
                    server.speech_stream(&request, &self.cancel, receive).map(|done| done.samples)
                },
                receive,
                |_, id| {
                    if let Err(error) = DIRTY_HIGGS.clear(&server, speaking, true, unload) {
                        tracing::error!("audiocpp_server {} failed to unload changed {id}: {error}", server.pid());
                    }
                },
            )
        })
    }
}

impl Drop for Higgs {
    fn drop(&mut self) {
        // Higgs is in the configuration of every build's server, but only the one it was loaded on carries its weights:
        // unloading it everywhere would wait for another stage's gate while tts_host holds the model swap.
        let (server, id) = self.connection.higgs_session();
        defer_unload_owned(server, vec![id]);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    include!("acpp/stream_tests.rs");

    use super::out_of_memory;
    use super::{backend_key, one_at_a_time, try_one_at_a_time, with_server_gate, AtomicBool, Backend, Build, Ordering};
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;
    use std::io::{BufRead, Read, Write};
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn transfer_requires_complete_wav_header_and_data() {
        let stop = AtomicBool::new(false);
        let wav = crate::audio::wavio::encode_wav(&[0.25; 16], 48000, 1);
        for end in [0, 7, 30, wav.len() - 2, wav.len() - 1] {
            assert!(super::decode_wav(&wav[..end], &stop).is_err());
        }
        assert_eq!(super::decode_wav(&wav, &stop).unwrap().0.len(), 16);
        let empty = crate::audio::wavio::encode_wav(&[], 48000, 1);
        assert!(super::decode_wav(&empty, &stop).is_err());
    }

    #[test]
    fn higgs_transfer_never_keeps_a_prefix_after_error_or_short_completion() {
        use super::{AcppError, complete_higgs_stream};
        let stop = AtomicBool::new(false);
        let frames = vec![0.25; 1920];
        assert_eq!(complete_higgs_stream(Ok(1920), frames.clone(), &stop).unwrap(), frames);
        assert!(complete_higgs_stream(Ok(0), Vec::new(), &stop).is_err());
        assert!(complete_higgs_stream(Ok(2880), frames.clone(), &stop).is_err());
        let broken = AcppError::Protocol("missing [DONE]".into());
        assert!(complete_higgs_stream(Err(broken), frames.clone(), &stop).is_err());
        stop.store(true, Ordering::SeqCst);
        assert_eq!(complete_higgs_stream(Ok(1920), frames, &stop).unwrap_err(), crate::jobs::CANCELLED);
    }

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

    pub(crate) fn higgs_fixture(root: &std::path::Path) -> std::path::PathBuf {
        make_higgs_fixture(root, true)
    }

    fn make_higgs_fixture(root: &std::path::Path, full: bool) -> std::path::PathBuf {
        let dir = root.join("custom");
        std::fs::create_dir(&dir).unwrap();
        for (name, data) in [
            ("voice.GgUf", "GGUFa"),
            ("config.json", r#"{"model_type":"higgs_audio_v3","id":"a"}"#),
            ("tokenizer.json", r#"{"id":"a"}"#),
            ("tokenizer_config.json", r#"{"id":"a"}"#),
            ("higgs_audio_v2_tokenizer_config.json", r#"{"id":"a"}"#),
            ("chat_template.jinja", "a"),
        ] {
            if !full && matches!(name, "tokenizer_config.json" | "higgs_audio_v2_tokenizer_config.json" | "chat_template.jinja") {
                continue;
            }
            std::fs::write(dir.join(name), data).unwrap();
        }
        touch(&root.join("higgs-q6_k/q6_k.gguf"));
        std::fs::write(root.join("active.json"), serde_json::json!({
            "tts_backend":"cpu", "tts":"q6_k", "higgs_model":dir
        }).to_string()).unwrap();
        dir
    }

    #[test]
    fn higgs_reconnect_reconciles_selection_after_start_and_before_streaming() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, HiggsRender, Model, Mutex, SpeechServer};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let other = tempfile::tempdir().unwrap();
        let other_dir = higgs_fixture(other.path());
        let active = root.join("active.json");
        let original = std::fs::read(&active).unwrap();
        let model = Model::selected_higgs(root).unwrap();
        let client = SpeechServer {
            repo_root: root.into(), models_root: root.into(), build: model.build(), model,
            current: Mutex::new(Arc::new(0)),
        };
        let stop = AtomicBool::new(false);
        let held = one_at_a_time(backend_key(client.backend()));
        for changed in [
            serde_json::json!({"tts_backend":"cpu","higgs_model":other_dir}),
            serde_json::json!({"tts_backend":"cpu","tts":"q6_k"}),
            serde_json::json!({"tts_backend":"gpu","higgs_model":if cfg!(target_os = "macos") { &other_dir } else { &dir }}),
        ] {
            let previous = client.current();
            let render = HiggsRender::default();
            let switch = || std::fs::write(&active, changed.to_string()).unwrap();
            let result = client.refresh_higgs(&held, &stop, Some(&render), None, |_, _, _, _| {
                switch();
                Ok(Arc::new(1))
            });
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            assert!(Arc::ptr_eq(&previous, &client.current()));
            std::fs::write(&active, &original).unwrap();
            let live = client.refresh_higgs(&held, &stop, Some(&render), None, |_, _, _, _| Ok(Arc::new(2))).unwrap();
            switch();
            let result: Result<(), String> = render.stream(&client.model, &live, &held,
                |_| panic!("sent stale speech request"), &mut |_| panic!("played stale audio"),
                |_, _| panic!("unloaded before sending"));
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            std::fs::write(&active, &original).unwrap();
        }
    }

    #[test]
    fn higgs_lazy_catalogue_uses_physical_directory_not_selection_alias() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Model};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let alias = root.join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        #[cfg(windows)]
        let alias = {
            std::fs::create_dir(&alias).unwrap();
            alias.join("..").join("custom")
        };
        std::fs::write(root.join("active.json"), serde_json::json!({
            "tts_backend":"cpu", "higgs_model":alias
        }).to_string()).unwrap();
        let model = Model::selected_higgs(root).unwrap();
        let held = one_at_a_time(backend_key(model.build().backend()));
        let path = super::open_higgs(root, root, &model, &held, |_, config, _, id| {
            Ok(Arc::new(config.models.iter().find(|m| m.id == id).unwrap().path.clone()))
        }).unwrap();
        assert_eq!(*path, dir.canonicalize().unwrap().join("voice.GgUf"));
        assert_ne!(*path, alias.join("voice.GgUf"));
        #[cfg(unix)]
        {
            let other = tempfile::tempdir().unwrap();
            let replacement = higgs_fixture(other.path());
            std::fs::write(replacement.join("voice.GgUf"), "GGUFb").unwrap();
            std::fs::remove_file(&alias).unwrap();
            std::os::unix::fs::symlink(replacement, &alias).unwrap();
            assert_eq!(std::fs::read(path.as_ref()).unwrap(), b"GGUFa");
            assert!(model.check().is_err());
        }
    }

    #[test]
    fn higgs_installed_custom_prefix_uses_static_id_without_a_watcher() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, HiggsRender, Model, HIGGS};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join("higgs-custom-test/custom-test.gguf");
        touch(&path);
        // Exercise the same installed (directory, quant) pair as a portable
        // override without changing the environment of parallel tests.
        std::fs::write(root.join("active.json"), r#"{"tts_backend":"cpu","tts":"custom-test"}"#).unwrap();
        let snapshot = crate::engines::tts_host::RenderSnapshot::capture(root, HIGGS, None).unwrap().unwrap();
        assert_eq!(snapshot.tag(), "higgs:custom-test");
        snapshot.verify(HIGGS, None, &snapshot.tag()).unwrap();
        let model = Model::selected_higgs(root).unwrap();
        assert_eq!(model.higgs_entry(), (path.as_path(), None));
        assert!(super::models(root).iter().any(|m| m.id == HIGGS && m.path == path));
        let held = one_at_a_time(backend_key(model.build().backend()));
        let live = super::open_higgs(root, root, &model, &held, |_, config, _, id| {
            assert_eq!(id, HIGGS);
            assert!(config.models.iter().any(|m| m.id == id && m.path == path));
            Ok(Arc::new(1))
        }).unwrap();
        let render = HiggsRender::default();
        let sent = render.stream(&model, &live, &held, |_| true, &mut |_| panic!(), |_, _| panic!()).unwrap();
        assert!(sent);
        assert!(render.session.lock().unwrap().is_none());
    }

    #[test]
    fn higgs_readiness_uses_exact_case_and_never_substitutes_installed_weights() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let path = dir.join("voice.GgUf");
        assert_eq!(super::higgs_gguf(root), path);
        std::fs::write(dir.join("another.gguf"), "GGUFb").unwrap();
        assert!(!super::higgs_gguf(root).is_file());
        std::fs::remove_file(dir.join("another.gguf")).unwrap();
        std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
        assert!(!super::higgs_gguf(root).is_file());
        std::fs::write(root.join("active.json"), r#"{"tts":"q6_k"}"#).unwrap();
        assert_eq!(super::higgs_gguf(root), root.join("higgs-q6_k/q6_k.gguf"));
    }

    #[cfg(windows)]
    #[test]
    fn higgs_reconnect_and_rearm_survive_phrase_worker_exit() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, Model, Mutex, SpeechServer};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let client = SpeechServer {
            repo_root: root.into(), models_root: root.into(), build: model.build(), model,
            current: Mutex::new(Arc::new(1)),
        };
        let render = HiggsRender::default();
        let stop = AtomicBool::new(false);
        let phrase = |reconnect: bool| {
            std::thread::scope(|scope| scope.spawn(|| {
                let held = one_at_a_time(backend_key(client.backend()));
                let running = (!reconnect).then(|| client.current());
                let live = client.refresh_higgs(&held, &stop, Some(&render), running, |_, _, _, _| {
                    assert!(reconnect);
                    Ok(Arc::new(2))
                })?;
                render.stream(&client.model, &live, &held, |receive| {
                    assert!(matches!(receive(&[0.1]), Flow::Continue));
                }, &mut |_| Flow::Continue, |_, _| panic!("unchanged server reset"))
            }).join().unwrap())
        };
        phrase(true).unwrap();
        phrase(false).unwrap();
        std::fs::write(dir.join("notes.txt"), "unrelated").unwrap();
        phrase(false).unwrap();
        phrase(false).unwrap();
        std::fs::write(dir.join("chat_template.jinja"), "b").unwrap();
        assert_eq!(phrase(false).unwrap_err(), t!("render-model-changed"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_search_only_parent_cannot_redirect_the_lazy_loader() {
        use super::{HiggsInputs, HiggsWatch, Model};
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parent = root.join("shared");
        let saved = root.join("saved");
        let other = root.join("other");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&other).unwrap();
        let dir = higgs_fixture(&parent);
        let replacement = higgs_fixture(&other);
        std::fs::write(replacement.join("voice.GgUf"), "GGUFb").unwrap();
        std::fs::copy(parent.join("active.json"), root.join("active.json")).unwrap();
        // Owner gets the same search-only access as a guest under 0711.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o111)).unwrap();
        let model = Model::selected_higgs(root).unwrap();
        let watch = HiggsWatch::new(&dir).unwrap();
        assert!(watch.unchanged(&model).unwrap());
        let inputs = HiggsInputs::prepare(root, &model).unwrap();
        if std::fs::read_dir(&parent).is_err() {
            assert!(inputs.watch.is_some());
        }
        std::fs::rename(&parent, &saved).unwrap();
        std::fs::rename(&other, &parent).unwrap();
        if inputs.watch.is_some() {
            assert_eq!(std::fs::read(&inputs.path).unwrap(), b"GGUFa");
        }
        assert!(!matches!(watch.unchanged(&model), Ok(true)));
        std::fs::rename(&parent, &other).unwrap();
        std::fs::rename(&saved, &parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read(&inputs.path).unwrap(), b"GGUFa");
    }

    #[cfg(unix)]
    #[test]
    fn higgs_shared_mapping_invalidates_stream_and_reconnect_despite_private_copy() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsInputs, HiggsRender, HiggsWatch, Model, Mutex, SpeechServer};
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        for name in ["voice.GgUf", "chat_template.jinja"] {
            let file = std::fs::File::options().read(true).write(true).open(dir.join(name)).unwrap();
            let len = file.metadata().unwrap().len() as usize;
            let mapping = unsafe {
                libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED, file.as_raw_fd(), 0)
            };
            assert_ne!(mapping, libc::MAP_FAILED);
            drop(file);
            let last = unsafe { mapping.cast::<u8>().add(len - 1) };
            unsafe { last.write_volatile(b'a') };
            let model = Model::selected_higgs(root).unwrap();
            let (path, version) = model.higgs_entry();
            let inputs = HiggsInputs::snapshot(root, path, version.unwrap()).unwrap();
            let server = Arc::new(1);
            let client = SpeechServer {
                repo_root: root.into(), models_root: root.into(), build: model.build(), model,
                current: Mutex::new(server.clone()),
            };
            let held = one_at_a_time(backend_key(client.backend()));
            let bound = || HiggsRender {
                private_inputs: inputs.watch.clone(),
                ..HiggsRender::bound(&server, HiggsWatch::shared_fixture(&dir).unwrap())
            };
            let render = bound();
            let reconnect = bound();
            use crate::engines::tts_host::HIGGS_READS;
            HIGGS_READS.set(0);
            client.refresh_higgs(&held, &AtomicBool::new(false), Some(&render),
                Some(server.clone()), |_, _, _, _| panic!("unexpected reload")).unwrap();
            render.stream(&client.model, &server, &held, |receive| {
                assert!(matches!(receive(&[0.2]), Flow::Continue));
                assert!(matches!(receive(&[0.1]), Flow::Continue));
            }, &mut |_| Flow::Continue, |_, _| panic!()).unwrap();
            assert_eq!(HIGGS_READS.get(), 1, "one source check per shared phrase");
            let warm = bound();
            let bytes: u64 = inputs.watch.as_ref().unwrap().watch.digests.values().map(|v| v.0).sum();
            super::changes::COMPARISON_BYTES.set(0);
            for _ in 0..3 {
                warm.stream(&client.model, &server, &held, |receive| {
                    assert!(matches!(receive(&[0.1]), Flow::Continue));
                }, &mut |_| Flow::Continue, |_, _| panic!("unchanged source")).unwrap();
            }
            assert_eq!(HIGGS_READS.get(), 2, "one digest per shared operation");
            // The first dispatch uses Model::check. The five remaining
            // boundaries compare only the writable source, never the copy.
            assert_eq!(super::changes::COMPARISON_BYTES.get(), 5 * bytes);
            unsafe { last.write_volatile(b'b') };
            let stale = warm.stream(&client.model, &server, &held, |receive| {
                unsafe { last.write_volatile(b'a') };
                receive(&[0.2])
            }, &mut |_| panic!("stale audio"), |_, _| panic!("sent stale request"));
            assert_eq!(stale.err().unwrap(), t!("render-model-changed"));
            assert_eq!(unsafe { last.read_volatile() }, b'b', "must reject before sending");
            unsafe { last.write_volatile(b'a') };
            let silent = bound();
            let mut reset = false;
            let result = render.stream(&client.model, &server, &held, |receive| {
                unsafe { last.write_volatile(b'b') };
                assert!(matches!(receive(&[0.3]), Flow::Stop));
            }, &mut |_| panic!("stale audio"), |_, _| reset = true);
            assert!(reset);
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            let no_audio = silent.stream(&client.model, &server, &held, |_| (),
                &mut |_| panic!(), |_, _| {});
            assert_eq!(no_audio.unwrap_err(), t!("render-model-changed"));
            let refreshed = client.refresh_higgs(&held, &AtomicBool::new(false), Some(&reconnect),
                None, |_, _, _, _| panic!("reconnected after mutation"));
            assert_eq!(refreshed.unwrap_err(), t!("render-model-changed"));
            unsafe { last.write_volatile(b'a') };
            assert_eq!(unsafe { libc::munmap(mapping, len) }, 0);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_shared_sidecar_publication_does_not_read_protected_weights() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsInputs, HiggsRender, HiggsWatch, Model};
        use super::changes::COMPARISON_BYTES;
        use crate::engines::tts_host::{HIGGS_READS, VersionedSnapshot};
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root).canonicalize().unwrap();
        let sidecar = dir.join("chat_template.jinja");
        let file = std::fs::File::options().read(true).write(true).open(&sidecar).unwrap();
        let mapping = unsafe {
            libc::mmap(std::ptr::null_mut(), 1, libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED, file.as_raw_fd(), 0)
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        drop(file);
        unsafe { mapping.cast::<u8>().write_volatile(b'a') };
        let source = HiggsWatch::mixed_fixture(&dir).unwrap();
        let model = Model::selected_higgs(root).unwrap();
        let (path, version) = model.higgs_entry();
        assert_eq!(source.read_source(&dir).unwrap().1, version.unwrap());
        assert!(source.can_check_version());
        let inputs = HiggsInputs::snapshot(root, path, version.unwrap()).unwrap();
        source.bind_inputs(&model, inputs.watch.as_ref().unwrap());
        let snapshot = VersionedSnapshot::watched_higgs(model.clone(), source.clone());
        let verify = || snapshot.verify(super::HIGGS, None, &snapshot.tag());
        let server = Arc::new(1);
        let held = one_at_a_time(backend_key(model.build().backend()));
        let render = HiggsRender {
            private_inputs: inputs.watch.clone(),
            ..HiggsRender::bound(&server, source)
        };
        HIGGS_READS.set(0);
        COMPARISON_BYTES.set(0);
        for _ in 0..3 {
            render.stream(&model, &server, &held, |receive| {
                assert!(matches!(receive(&[0.1]), Flow::Continue));
            }, &mut |_| Flow::Continue, |_, _| panic!()).unwrap();
        }
        assert_eq!(COMPARISON_BYTES.get(), 6);
        verify().unwrap();
        assert_eq!(COMPARISON_BYTES.get(), 7);
        let time = sidecar.metadata().unwrap().modified().unwrap();
        unsafe { mapping.cast::<u8>().write_volatile(b'b') };
        assert_eq!(verify().unwrap_err(), t!("render-model-changed"));
        assert_eq!(unsafe { libc::munmap(mapping, 1) }, 0);
        std::fs::File::options().write(true).open(&sidecar).unwrap().set_modified(time).unwrap();
        assert_eq!(verify().unwrap_err(), t!("render-model-changed"));
        assert_eq!(HIGGS_READS.get(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_lease_protected_phrases_read_neither_source_nor_private_copy() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsInputs, HiggsRender, HiggsWatch, Model};
        use crate::engines::tts_host::HIGGS_READS;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let (path, version) = model.higgs_entry();
        let inputs = HiggsInputs::snapshot(root, path, version.unwrap()).unwrap();
        let server = Arc::new(1);
        let held = one_at_a_time(backend_key(model.build().backend()));
        let render = HiggsRender {
            private_inputs: inputs.watch.clone(),
            ..HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap())
        };
        super::changes::COMPARISON_BYTES.set(0);
        HIGGS_READS.set(0);
        for _ in 0..3 {
            render.stream(&model, &server, &held, |receive| {
                assert!(matches!(receive(&[0.2]), Flow::Continue));
            }, &mut |_| Flow::Continue, |_, _| panic!()).unwrap();
        }
        assert_eq!(super::changes::COMPARISON_BYTES.get(), 0);
        assert_eq!(HIGGS_READS.get(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_reclaims_abandoned_snapshots_without_removing_live_inputs() {
        use super::{HiggsInputs, Model};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let (path, version) = model.higgs_entry();
        let live = HiggsInputs::snapshot(root, path, version.unwrap()).unwrap();
        let mut abandoned = HiggsInputs::snapshot(root, path, version.unwrap()).unwrap();
        let (directory, lock) = abandoned._snapshot.take().unwrap();
        let orphan = directory.keep();
        drop(abandoned);
        let cache = root.join("temp");
        let unrelated = tempfile::Builder::new().prefix("higgs-inputs-").tempdir_in(&cache).unwrap();
        HiggsInputs::reclaim(&cache).unwrap();
        assert!(orphan.is_dir());
        // Simulate exit without running the resident's TempDir destructor.
        drop(lock);
        let _next = HiggsInputs::prepare(root, &model).unwrap();
        assert!(!orphan.exists());
        assert!(unrelated.path().is_dir());
        assert_eq!(std::fs::read(&live.path).unwrap(), b"GGUFa");
        let live_path = live.path.clone();
        drop(live);
        assert!(!live_path.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_shared_inputs_are_copied_once_and_bound_to_the_verified_digest() {
        use super::{HiggsInputs, Model};
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let (path, version) = model.higgs_entry();
        let version = version.unwrap();
        // Simulate a different effective UID without chown or capabilities.
        let other = path.metadata().unwrap().uid().wrapping_add(1);
        let writer = std::fs::File::options().write(true).open(path).unwrap();
        assert!(super::changes::input_metadata(path, other).unwrap().is_file());
        drop(writer);
        let inputs = HiggsInputs::snapshot(root, path, version).unwrap();
        let id = super::higgs_id(Some(version));
        let configure = || inputs.configure(super::config(root, super::catalogue(root, Some(model.higgs_entry())), model.build()), &id);
        let server_path = configure().unwrap().models.into_iter().find(|m| m.id == id).unwrap().path;
        assert_ne!(server_path, path);
        std::fs::write(path, "GGUFb").unwrap();
        std::fs::write(dir.join("chat_template.jinja"), "b").unwrap();
        assert_eq!(std::fs::read(&server_path).unwrap(), b"GGUFa");
        assert_eq!(std::fs::read(server_path.with_file_name("chat_template.jinja")).unwrap(), b"a");
        assert_eq!(configure().unwrap().models.into_iter().find(|m| m.id == id).unwrap().path, server_path);
        assert!(HiggsInputs::snapshot(root, path, version).is_err());
        std::fs::write(path, "GGUFa").unwrap();
        assert!(HiggsInputs::snapshot(root, path, version).is_err());
        std::fs::remove_file(server_path.with_file_name("tokenizer.json")).unwrap();
        assert!(configure().is_err());
        drop(inputs);
        assert!(!server_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn higgs_replaced_directory_fifo_fails_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        std::fs::rename(&dir, root.join("saved")).unwrap();
        let name = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (tx, rx) = channel();
        let worker = std::thread::spawn(move || tx.send(super::HiggsWatch::new(&dir).is_err()).unwrap());
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
        worker.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_retained_dirty_shared_mapping_blocks_capture_and_lazy_load() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, HiggsRender, HiggsWatch, Model};
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        for name in ["voice.GgUf", "chat_template.jinja"] {
            let path = dir.join(name);
            let model = Model::selected_higgs(root).unwrap();
            let held = one_at_a_time(backend_key(model.build().backend()));
            let server = Arc::new(1);
            let render = HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap());
            let file = std::fs::File::options().read(true).write(true).open(&path).unwrap();
            let len = file.metadata().unwrap().len() as usize;
            let mapping = unsafe {
                libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0)
            };
            assert_ne!(mapping, libc::MAP_FAILED);
            drop(file);
            let last = unsafe { mapping.cast::<u8>().add(len - 1) };
            unsafe { last.write_volatile(b'a') };
            let capture = HiggsWatch::new(&dir);
            unsafe { last.write_volatile(b'b') };
            let result = render.stream(&model, &server, &held, |_| true, &mut |_| panic!(), |_, _| panic!());
            unsafe { last.write_volatile(b'a') };
            assert_eq!(unsafe { libc::munmap(mapping, len) }, 0);
            assert!(capture.is_err());
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            assert!(HiggsWatch::new(&dir).unwrap().unchanged(&model).unwrap());
        }
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn higgs_minimal_directory_ignores_unrelated_files_but_not_optional_sidecars() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, HiggsWatch, Model};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        // Construct minimal input directly. Creating then unlinking the
        // optional inputs queues the very removal events this test observes.
        let dir = make_higgs_fixture(root, false);
        let model = Model::selected_higgs(root).unwrap();
        let held = one_at_a_time(backend_key(model.build().backend()));
        let server = Arc::new(1);
        let watch = HiggsWatch::new(&dir).unwrap();
        let render = HiggsRender::bound(&server, watch.clone());
        let mut heard = Vec::new();
        render.stream(&model, &server, &held, |receive| {
            let file = dir.join(".DS_Store");
            std::fs::write(&file, "metadata").unwrap();
            assert!(matches!(receive(&[0.2]), Flow::Continue));
            std::fs::remove_file(file).unwrap();
        }, &mut |samples| {
            heard.extend_from_slice(samples);
            Flow::Continue
        }, |_, _| panic!("invalidated unchanged minimal model")).unwrap();
        assert_eq!(heard, [0.2]);
        let file = dir.join("chat_template.jinja");
        std::fs::write(&file, "a").unwrap();
        std::fs::remove_file(file).unwrap();
        assert!(!watch.unchanged(&model).unwrap());
    }

    #[test]
    fn higgs_unrelated_files_do_not_interrupt_the_render() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, HiggsWatch, Model};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let held = one_at_a_time(backend_key(model.build().backend()));
        let server = Arc::new(1);
        let watch = HiggsWatch::new(&dir).unwrap();
        let render = HiggsRender::bound(&server, watch.clone());
        let mut heard = Vec::new();
        render.stream(&model, &server, &held, |receive| {
            for name in ["README.md", "download.log", "notes.json"] {
                let file = dir.join(name);
                std::fs::write(&file, "first").unwrap();
                std::fs::write(&file, "second").unwrap();
                std::fs::remove_file(file).unwrap();
                assert!(matches!(receive(&[0.2]), Flow::Continue));
            }
        }, &mut |samples| {
            heard.extend_from_slice(samples);
            Flow::Continue
        }, |_, _| panic!("invalidated unchanged weights")).unwrap();
        assert_eq!(heard, [0.2; 3]);
        std::fs::write(dir.join("tokenizer_config.json"), "{}").unwrap();
        assert!(!watch.unchanged(&model).unwrap());
        assert!(!watch.unchanged(&model).unwrap());
    }

    #[test]
    fn higgs_failed_unload_blocks_only_the_affected_session_until_cleanup() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, DirtyHiggs, Mutex, SUPERTONIC};
        let held = one_at_a_time(backend_key(Backend::Cpu));
        let dirty = DirtyHiggs(Mutex::new(Vec::new()));
        let server = Arc::new(Mutex::new(vec![SUPERTONIC, "higgs-custom-a"]));
        let other = Arc::new(Mutex::new(vec![SUPERTONIC]));
        let failed = || Err("unload refused".to_owned());
        assert!(dirty.clear(&server, &held, true, failed).is_err());
        assert!(dirty.clear(&server, &held, false, failed).is_err());
        assert!(server.lock().unwrap().contains(&SUPERTONIC));
        dirty.clear(&other, &held, false, || panic!("touched another server")).unwrap();
        dirty.clear(&server, &held, false, || {
            server.lock().unwrap().retain(|id| *id != "higgs-custom-a");
            Ok(())
        }).unwrap();
        assert_eq!(*server.lock().unwrap(), [SUPERTONIC]);
        dirty.clear(&server, &held, false, || panic!("already clean")).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn higgs_writers_are_excluded_only_while_loading_and_streaming() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, HiggsRender, HiggsWatch, Model};
        use std::fs::{self, OpenOptions};
        use std::io::{Seek, SeekFrom, Write};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let held = one_at_a_time(backend_key(model.build().backend()));
        let inputs: Vec<_> = fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        let writer = |path: &std::path::Path| OpenOptions::new().write(true).open(path);
        let assert_protected = || {
            for path in &inputs {
                assert_eq!(writer(path).unwrap_err().raw_os_error(), Some(32), "{}", path.display());
                assert!(fs::rename(path, dir.join("swapped")).is_err());
                assert!(!fs::read(path).unwrap().is_empty());
            }
        };
        let server = super::open_higgs(root, root, &model, &held, |_, _, _, _| {
            assert_protected();
            Ok(Arc::new(1))
        }).unwrap();
        let render = HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap());
        for _ in 0..2 {
            render.stream(&model, &server, &held, |_| assert_protected(),
                &mut |_| panic!(), |_, _| panic!("unchanged model")).unwrap();
            for path in &inputs {
                drop(writer(path).unwrap());
            }
        }
        for path in &inputs {
            let original = fs::read(path).unwrap();
            let offset = original.iter().rposition(|&b| b == b'a').unwrap();
            let watch = HiggsWatch::new(&dir).unwrap();
            let session = HiggsRender::bound(&server, watch.clone());
            let mut file = writer(path).unwrap();
            file.seek(SeekFrom::Start(offset as u64)).unwrap();
            file.write_all(b"b").unwrap();
            assert!(watch.pin().is_err());
            assert!(HiggsWatch::new(&dir).is_err());
            let load = super::open_higgs::<i32>(root, root, &model, &held, |_, _, _, _| panic!("loaded with an open writer"));
            assert!(load.is_err());
            let send: Result<(), String> = session.stream(&model, &server, &held, |_| panic!("sent with an open writer"),
                &mut |_| panic!(), |_, _| panic!("nothing sent"));
            assert!(send.is_err());
            drop(file);
            fs::write(path, original).unwrap();
            assert!(watch.pin().is_err());
        }
        let fresh = HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap());
        let failed = fresh.stream(&model, &server, &held, |_| Err::<(), _>("transport"),
            &mut |_| panic!(), |_, _| panic!()).unwrap();
        assert_eq!(failed, Err("transport"));
        for path in &inputs {
            drop(writer(path).unwrap());
        }
    }

    #[test]
    #[cfg(unix)]
    fn higgs_lazy_load_rejects_transient_optional_sidecars() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, HiggsWatch, Model, Mutex};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let server = Arc::new(Mutex::new(None::<Vec<u8>>));
        for name in ["chat_template.jinja", "tokenizer_config.json", "higgs_audio_v2_tokenizer_config.json"] {
            let path = dir.join(name);
            let original = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let model = Model::selected_higgs(root).unwrap();
            let held = one_at_a_time(backend_key(model.build().backend()));
            for callback in [false, true] {
                let watch = HiggsWatch::new(&dir).unwrap();
                let render = HiggsRender::bound(&server, watch.clone());
                let result = render.stream(&model, &server, &held, |receive| {
                    if callback {
                        let staged = dir.join("download.tmp");
                        std::fs::write(&staged, &original).unwrap();
                        std::fs::rename(staged, &path).unwrap();
                    } else {
                        std::fs::write(&path, &original).unwrap();
                    }
                    *server.lock().unwrap() = Some(std::fs::read(&path).unwrap());
                    std::fs::remove_file(&path).unwrap();
                    if callback {
                        assert!(matches!(receive(&[0.8]), Flow::Stop));
                    }
                }, &mut |_| panic!("published transient sidecar audio"), |resident, id| {
                    assert!(std::ptr::eq(resident, server.as_ref()));
                    assert_eq!(id, super::higgs_id(model.higgs_entry().1));
                    assert_eq!(resident.lock().unwrap().take().unwrap(), original);
                });
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
                assert!(server.lock().unwrap().is_none());
                assert!(render.session.lock().unwrap().is_none());
                assert!(!watch.unchanged(&model).unwrap());
                model.check().unwrap();
            }
            std::fs::write(path, original).unwrap();
        }
    }

    #[test]
    #[cfg(unix)]
    fn higgs_lazy_load_rejects_restored_directory_after_swap() {
        restored_directory_swap(0);
    }

    #[test]
    #[cfg(unix)]
    fn higgs_lazy_load_rejects_restored_parent_and_grandparent() {
        restored_directory_swap(1);
        restored_directory_swap(2);
    }

    #[cfg(unix)]
    fn restored_directory_swap(depth: usize) {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, HiggsWatch, Model, Mutex};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("original/models");
        let other = temp.path().join("other/models");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let dir = higgs_fixture(&root);
        let alternate = higgs_fixture(&other);
        std::fs::write(alternate.join("voice.GgUf"), "GGUFb").unwrap();
        let target = dir.ancestors().nth(depth).unwrap();
        let replacement = alternate.ancestors().nth(depth).unwrap();
        let saved = temp.path().join("saved");
        let model = Model::selected_higgs(&root).unwrap();
        let held = one_at_a_time(backend_key(model.build().backend()));
        let server = Arc::new(Mutex::new(None::<Vec<u8>>));
        for callback in [false, true] {
            let watch = HiggsWatch::new(&dir).unwrap();
            let render = HiggsRender::bound(&server, watch.clone());
            let result = render.stream(&model, &server, &held, |receive| {
                std::fs::rename(target, &saved).unwrap();
                std::fs::rename(replacement, target).unwrap();
                *server.lock().unwrap() = Some(std::fs::read(model.higgs_entry().0).unwrap());
                std::fs::rename(target, replacement).unwrap();
                std::fs::rename(&saved, target).unwrap();
                if callback {
                    assert!(matches!(receive(&[0.8]), Flow::Stop));
                }
            }, &mut |_| panic!("published replacement audio"), |resident, id| {
                assert!(std::ptr::eq(resident, server.as_ref()));
                assert_eq!(id, super::higgs_id(model.higgs_entry().1));
                assert_eq!(resident.lock().unwrap().take().unwrap(), b"GGUFb");
            });
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            assert!(server.lock().unwrap().is_none());
            assert!(render.session.lock().unwrap().is_none());
            assert!(!watch.unchanged(&model).unwrap());
            model.check().unwrap();
        }
    }

    #[test]
    fn higgs_lazy_load_rejects_transient_weights_and_clears_the_actual_resident() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Flow, HiggsRender, HiggsWatch, Model, Mutex};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let id = super::higgs_id(model.higgs_entry().1);
        let server = Arc::new(Mutex::new(None::<Vec<u8>>));
        let held = one_at_a_time(backend_key(model.build().backend()));
        for file in ["voice.GgUf", "chat_template.jinja"] {
            let path = dir.join(file);
            let original = std::fs::read(&path).unwrap();
            let mut replacement = original.clone();
            *replacement.last_mut().unwrap() = b'b';
            for sends_piece in [false, true] {
                let render = HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap());
                let mut heard = Vec::new();
                let result = render.stream(&model, &server, &held, |receive| {
                    #[cfg(windows)]
                    {
                        assert_eq!(std::fs::write(&path, &replacement).unwrap_err().raw_os_error(), Some(32));
                        // An existing input is pinned; an additional GGUF can
                        // still appear and disappear while the server loads.
                        let transient = dir.join("transient.gguf");
                        std::fs::write(&transient, &replacement).unwrap();
                        *server.lock().unwrap() = Some(std::fs::read(&transient).unwrap());
                        std::fs::remove_file(transient).unwrap();
                    }
                    #[cfg(unix)]
                    {
                        std::fs::write(&path, &replacement).unwrap();
                        *server.lock().unwrap() = Some(std::fs::read(&path).unwrap());
                        std::fs::write(&path, &original).unwrap();
                    }
                    if sends_piece {
                        assert!(matches!(receive(&[0.8]), Flow::Stop));
                    }
                }, &mut |samples| {
                    heard.extend_from_slice(samples);
                    Flow::Continue
                }, |resident, unloaded| {
                    assert!(std::ptr::eq(resident, server.as_ref()));
                    assert_eq!(unloaded, id);
                    assert_eq!(resident.lock().unwrap().take().unwrap(), replacement);
                });
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
                assert!(heard.is_empty());
                assert!(server.lock().unwrap().is_none());
                assert!(render.session.lock().unwrap().is_none());
                assert_eq!(Model::selected_higgs(root).unwrap(), model);
                let fresh = HiggsRender::bound(&server, HiggsWatch::new(&dir).unwrap());
                fresh.stream(&model, &server, &held, |receive| {
                    let mut resident = server.lock().unwrap();
                    let weights = resident.get_or_insert_with(|| std::fs::read(&path).unwrap());
                    assert_eq!(*weights, original);
                    receive(&[0.2]);
                }, &mut |samples| {
                    heard.extend_from_slice(samples);
                    Flow::Continue
                }, |_, _| panic!("unloaded unchanged weights")).unwrap();
                assert_eq!(heard, [0.2]);
                server.lock().unwrap().take();
            }
        }
    }

    #[test]
    fn higgs_render_reuses_only_an_unchanged_live_session() {
        use super::{Arc, HiggsRender, Model, Mutex, SpeechServer};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        let model = Model::selected_higgs(root).unwrap();
        let client = SpeechServer {
            repo_root: root.into(), models_root: root.into(), build: model.build(), model,
            current: Mutex::new(Arc::new(0)),
        };
        let stop = AtomicBool::new(false);
        let live = client.current();
        let bound = HiggsRender::bound(&live, super::HiggsWatch::new(&dir).unwrap());
        with_server_gate(client.backend(), None, |held| {
            let reused = client.refresh_higgs(held, &stop, Some(&bound), Some(live.clone()),
                |_, _, _, _| panic!("first warm phrase reopened a verified session"))?;
            assert!(Arc::ptr_eq(&live, &reused));
            Ok(())
        }).unwrap();
        let render = HiggsRender::default();
        let opens = std::cell::Cell::new(0);
        let phrase = |running| with_server_gate(client.backend(), None, |held| {
            client.refresh_higgs(held, &stop, Some(&render), running, |_, _, _, _| {
                opens.set(opens.get() + 1);
                Ok(Arc::new(opens.get()))
            })
        });
        let first = phrase(None).unwrap();
        for _ in 0..4 {
            assert!(Arc::ptr_eq(&first, &phrase(Some(first.clone())).unwrap()));
        }
        assert_eq!(opens.get(), 1);
        let second = phrase(None).unwrap();
        assert_eq!(opens.get(), 2);
        assert!(!Arc::ptr_eq(&first, &second));
        for name in ["voice.GgUf", "tokenizer.json"] {
            let path = dir.join(name);
            let stamp = path.metadata().unwrap().modified().unwrap();
            let original = std::fs::read(&path).unwrap();
            let mut changed = original.clone();
            let index = changed.iter().rposition(|b| *b == b'a').unwrap();
            changed[index] = b'b';
            let live = client.current();
            std::fs::write(&path, changed).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
            assert!(phrase(Some(live.clone())).is_err());
            assert!(Arc::ptr_eq(&live, &client.current()));
            std::fs::write(&path, original).unwrap();
            phrase(Some(live)).unwrap();
        }
    }

    #[test]
    fn higgs_reconnect_and_deferred_unload_follow_the_loaded_session() {
        let _fixture = crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK.blocking_lock();
        use super::{Arc, Model, Mutex, SpeechServer, HIGGS, SUPERTONIC};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = higgs_fixture(root);
        for name in ["duration_predictor", "text_encoder", "vector_estimator", "vocoder"] {
            touch(&root.join(format!("supertonic3/onnx/{name}.onnx")));
        }
        for voice in speech_engines::supertonic::VOICES {
            touch(&root.join(format!("supertonic3/voice_styles/{voice}.json")));
        }
        let model = Model::selected_higgs(root).unwrap();
        let id = super::higgs_id(model.higgs_entry().1);
        assert!(id.starts_with("higgs-custom-"));
        let build = model.build();
        let backend = build.backend();
        let running = Arc::new(super::config(root, super::catalogue(root, Some(model.higgs_entry())), build));
        let supertonic = || {
            let requested = super::config(root, super::models(root), build);
            assert!(!requested.models.iter().any(|m| m.id.starts_with(HIGGS)));
            let reused = super::shared_or_start(requested, SUPERTONIC, Some(running.clone()),
                |s| s, |_| true, |_| panic!("restarted the shared server")).unwrap();
            assert!(Arc::ptr_eq(&reused, &running));
        };
        supertonic();
        let client = SpeechServer {
            repo_root: root.into(), models_root: root.into(), build, model,
            current: Mutex::new(Arc::new(0)),
        };
        let stop = AtomicBool::new(false);
        let connect = |session| with_server_gate(client.backend(), None, |held| {
            client.refresh_higgs(held, &stop, None, None, |_, config, build, requested| {
                assert!(try_one_at_a_time(backend_key(build.backend())).is_none());
                assert_eq!(requested, id);
                assert!(config.models.iter().any(|m| m.id == id && m.path == dir.canonicalize().unwrap().join("voice.GgUf")));
                assert!(config.models.iter().any(|m| m.id == SUPERTONIC));
                assert!(!config.models.iter().any(|m| m.id == HIGGS));
                Ok(Arc::new(session))
            })
        });
        let first = connect(1).unwrap();
        let second = connect(2).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        let sidecar = dir.join("chat_template.jinja");
        std::fs::write(&sidecar, "b").unwrap();
        assert!(connect(3).is_err());
        let changed_model = Model::selected_higgs(root).unwrap();
        let changed = super::catalogue(root, Some(changed_model.higgs_entry()));
        assert!(changed.iter().any(|m| m.id.starts_with("higgs-custom-") && m.id != id));
        std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
        assert!(connect(4).is_err());
        supertonic();
        let requested = super::config(root, super::models(root), build);
        let restarted = super::shared_or_start(requested, SUPERTONIC, Some(running.clone()),
            |s| s, |_| false, |config| Ok(Arc::new(config))).unwrap();
        assert!(!Arc::ptr_eq(&restarted, &running));
        assert!(!restarted.models.iter().any(|m| m.id.starts_with(HIGGS)));
        assert!(!super::higgs_gguf(root).is_file());
        let remaining = super::models(root);
        assert!(remaining.iter().any(|m| m.id == SUPERTONIC));
        assert!(!remaining.iter().any(|m| m.id.starts_with(HIGGS)));
        let (server, unload_id) = client.higgs_session();
        let pool = super::PendingUnloads::default();
        let (tx, rx) = channel();
        let held = one_at_a_time(backend_key(backend));
        let unload = pool.pool(backend).start(move || {
            let _gate = one_at_a_time(backend_key(backend));
            tx.send((server, unload_id)).unwrap();
        }, |work| std::thread::Builder::new().spawn(work)).unwrap();
        drop(client);
        std::fs::write(root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert!(super::models(root).iter().any(|m| m.id == HIGGS && m.path.ends_with("q6_k.gguf")));
        drop(held);
        unload.join().unwrap();
        let (server, unload_id) = rx.recv().unwrap();
        assert!(Arc::ptr_eq(&server, &second));
        assert_eq!(unload_id, id);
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
        let prepared = higgs.speak(text, Some(&short), None, opts(), &mut |_| {}, false, &|| {}, None, None);
        eprintln!("after: the same reference prepared: {:?} in {:.1} s", prepared.as_ref().map(Vec::len), started.elapsed().as_secs_f64());
        let pid = higgs.server().pid();
        higgs.server().kill();
        let started = std::time::Instant::now();
        let again = higgs.speak(text, None, None, opts(), &mut |_| {}, false, &|| {}, None, None);
        eprintln!("server {pid} killed before a phrase: {:?} in {:.1} s, server now {}", again.as_ref().map(Vec::len), started.elapsed().as_secs_f64(), higgs.server().pid());
        let started = std::time::Instant::now();
        let mut pieces = 0;
        let cancelled = higgs.speak(&"Длинная фраза для отмены посреди синтеза. ".repeat(6), None, None, opts(), &mut |_| {
            pieces += 1;
            if pieces == 3 {
                higgs.cancel.store(true, Ordering::SeqCst);
            }
        }, false, &|| {}, None, None);
        eprintln!("cancelled at the third piece: {:?} after {:.1} s", cancelled.as_ref().map(Vec::len), started.elapsed().as_secs_f64());
        assert!(prepared.is_ok() && again.is_ok());
    }

    /// A reference prepared for Higgs is kept in the studio's cache, by the source's path, size and time: nothing new
    /// appears beside the source (a voice library stays the same set of voices), and a changed source is prepared anew.
    #[test]
    fn same_size_same_time_reference_replacement_reaches_higgs() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("source.wav");
        let cache = root.path().join("refs");
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000);
        let prepare = |frequency: f32| {
            let tone: Vec<_> = (0..24000).map(|i| 0.2 * (frequency * i as f32).sin()).collect();
            crate::audio::wavio::write_mono_f32(&src, &tone, 24000).unwrap();
            std::fs::File::options().write(true).open(&src).unwrap().set_modified(stamp).unwrap();
            super::prepared_reference(&cache, &src).unwrap()
        };
        let first = std::fs::read(prepare(0.04)).unwrap();
        let second = prepare(0.08);
        let expected = std::fs::read(&second).unwrap();
        assert_ne!(first, expected);
        std::fs::write(&second, first).unwrap();
        assert_eq!(std::fs::read(prepare(0.08)).unwrap(), expected);
    }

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

        let config = super::config(root.path(), super::models(root.path()), Build::Cpu);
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
