use super::packages;
use crate::engines::{self, acpp, models, recognition as asr_catalogue};
use acpp_server::{asset::Build, Mode, ModelEntry, ServerConfig, SERVERS};
use serde_json::{json, Value};
use speech_engines::qwen;
use std::{io::Read, path::Path, sync::Arc, time::Duration};

pub(crate) mod targets;

#[cfg(test)]
mod tests;

// Source inventory, not installation records: audio.cpp 7ec2ef77 (190 JSON model_specs plus the
// two natively registered Speech analysis families in CMakeLists.txt), transcribe.cpp 490110a7.
const AUDIO: &[&str] = &[
    "ace_music", "ace_step", "amphionlive_9b_fp8", "apollo", "ast_audioset", "audio8_asr",
    "audio8_tts", "audio_flamingo", "audiosr", "auk", "beat_this", "breeze_tts", "bs_roformer",
    "builtin_audio_utils", "canary_asr", "ced", "chatterbox", "chatterbox_turbo", "chotu_tts",
    "citrinet_asr", "cohere_asr", "cohere_asr2", "confucius4_r2t2", "confucius4_tts",
    "controlfoley", "cosyvoice3", "crisperwhisper", "dbs", "deformer", "dettato",
    "dialogue_sidon2", "ditto", "dots_tts", "dramabox", "echo_tts", "edda_asr", "f5_tts",
    "firered_audio", "firered_vad", "fireredtts3", "fish_atd", "fish_audio", "fish_drama3",
    "fish_realtime", "fluid_speech", "foundation_1", "fun_asr_nano", "gigaam_asr", "gigaam_vad",
    "gigaedge_tts", "glm_tts", "gradium_phonon", "granite5asr", "granite_speech5", "haas_asr",
    "haru", "heartmula", "higgs_audio_stt", "higgs_audio_tts", "htdemucs", "htdemucs_6stems",
    "hviske_asr", "hviske_asr_v6", "index_echo", "index_tts2", "inflect_v2", "irodori_tts",
    "irodori_tts_v5", "kale_tts", "kitten_tts", "kitten_tts2", "kokoro_tts", "kroko_asr",
    "kugelaudio", "latentsync", "lfm2_audio", "lfm3_audio", "lfm_d1_omni", "libra_tts",
    "liveavatar", "longcat_audiodit2", "m5_tts", "magenta_realtime_2", "magenta_realtime_3",
    "magpie_tts", "mat_tts_v3", "maya1", "meanvc2", "mel_band_roformer", "mesm_tts",
    "micro_wake_word", "midashenglm_gen", "ming3_audio", "ming3_tts", "minimax_h3",
    "minimax_music3", "miocodec", "miotts", "mira_tts", "mms_forced_aligner", "moonshine_asr",
    "moss_soundeffect", "moss_transcribe_diarize", "moss_tts_local", "moss_tts_nano",
    "moss_tts_v15", "moss_ttsd", "moss_voicegen", "mossformer2", "mulacover", "muscriptor",
    "musicgen", "nemo_conformer_ctc", "nemotron_3_diar", "nemotron_asr", "nemotron_transcribe",
    "neutts", "neutts_mini", "niagara_asr", "omnivoice", "open_wake_word", "outetts",
    "overtone", "owsm", "owsm_ctc", "parakeet_tdt", "personaplex", "phonon2_asr", "piper_tts",
    "plapre", "pocket_tts", "pocket_tts_small", "pulsevad", "qwen3_asr", "qwen3_forced_aligner",
    "qwen3_tts", "qwen_audio_jev", "realtime_reuse", "redimnet", "reuse", "reverb", "rosvot",
    "rvc", "sam_audio", "samsone", "sanotts", "sava", "seed_vc", "sense_asr", "sheetsage2",
    "sherpa_kws", "sidon", "silero_vad", "smart_turn", "soprano_tts", "sopro_tts",
    "sortformer_diar", "sortformer_diar_v2", "soulx_flashhead", "soulx_singer", "stable_audio",
    "supertonic", "talkinghead", "tf_gridnet", "tiny_voca", "tinyasr", "tone_color_vc",
    "underdog_bark3", "universr", "vevo2", "vibeasr", "vibevoice", "vibevoice_asr",
    "vibevoice_asr_streaming", "vieneu_v3_turbo", "voice_isolator", "voxcpm1", "voxcpm2",
    "voxlingua107", "voxmel_tts", "voxtral_realtime", "voxtral_tts", "voxtream3", "wespeaker",
    "whistle_asr", "xtts_v2", "yingmusic_singer_plus", "yue2", "zipvoice", "zonos2", "zonos3",
    "zonos3_small",
];

const TRANSCRIBE: &[&str] = &[
    "Nemotron-3-Diarization", "breeze-asr-25", "canary-180m-flash", "canary-1b", "canary-1b-flash",
    "canary-1b-v2", "canary-qwen-2.5b", "cohere-transcribe-03-2026", "cohere-transcribe-2.0",
    "cohere-transcribe-2.0-nano", "cohere-transcribe-arabic-07-2026",
    "diar_streaming_sortformer_4spk-v2.1", "fun-asr-mlt-nano-2512", "fun-asr-nano-2512",
    "gigaam-multilingual-v2-e2e-rnnt", "gigaam-v3-ctc", "gigaam-v3-e2e-ctc", "gigaam-v3-e2e-rnnt",
    "gigaam-v3-rnnt", "gigaam-v4-e2e-rnnt", "granite-4.0-1b-speech", "granite-speech-4.1-2b",
    "granite-speech-4.1-2b-nar", "granite-speech-4.1-2b-plus", "granite-speech-5.0-470m-turboctc",
    "granite-speech-5.0-470m-turboctc-nc", "lang-id-voxlingua107-ecapa", "medasr", "moonshine-base",
    "moonshine-base-ar", "moonshine-base-ja", "moonshine-base-ko", "moonshine-base-uk",
    "moonshine-base-vi", "moonshine-base-zh", "moonshine-streaming-medium", "moonshine-streaming-small",
    "moonshine-streaming-tiny", "moonshine-tiny", "moonshine-tiny-ar", "moonshine-tiny-ja",
    "moonshine-tiny-ko", "moonshine-tiny-uk", "moonshine-tiny-vi", "moonshine-tiny-zh",
    "moss-transcribe-diarize", "multitalker-parakeet-streaming-0.6b-v1",
    "nemotron-3.5-asr-streaming-0.6b", "nemotron-labs-unified-asr-0.6b",
    "nemotron-speech-streaming-en-0.6b", "orukeet", "parakeet-ctc-0.6b", "parakeet-ctc-1.1b",
    "parakeet-primeline", "parakeet-rnnt-0.6b", "parakeet-rnnt-1.1b", "parakeet-tdt-0.6b-v2",
    "parakeet-tdt-0.6b-v3", "parakeet-tdt-1.1b", "parakeet-tdt_ctc-1.1b", "parakeet-tdt_ctc-110m",
    "parakeet-ultra", "parakeet-unified-en-0.6b", "phonon-2", "qwen3-asr-0.6b", "qwen3-asr-1.7b", "sava",
    "sensevoice-small", "silero-vad-v6.2", "smart-turn-v3.2", "voxtral-mini-3b-2507",
    "voxtral-mini-4b-realtime-2602", "voxtral-small-24b-2507", "whisper-base", "whisper-base.en",
    "whisper-large", "whisper-large-v2", "whisper-large-v3", "whisper-large-v3-turbo", "whisper-medium",
    "whisper-medium.en", "whisper-small", "whisper-small.en", "whisper-tiny", "whisper-tiny.en",
];

const LIMIT: usize = 512 * 1024;
type Check<T> = Result<T, &'static str>;

struct Observation {
    config: ServerConfig,
    health: Value,
    models: Value,
}

async fn read_json(client: &reqwest::Client, port: u16, endpoint: &str) -> Check<Value> {
    let mut response = client.get(format!("http://127.0.0.1:{port}/{endpoint}"))
        .send().await.map_err(|_| "probe_failed")?;
    match response.status().as_u16() {
        200 => {}
        429 | 503 => return Err("busy"),
        _ => return Err("probe_failed"),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "probe_failed")? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err("probe_failed");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "unknown_schema")
}

fn local_port(config: &ServerConfig) -> Check<u16> {
    let file = std::fs::File::open(config.config_path()).map_err(|_| "probe_failed")?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).map_err(|_| "probe_failed")?;
    if bytes.len() > LIMIT {
        return Err("probe_failed");
    }
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| "unknown_schema")?;
    if data["host"] != "127.0.0.1" || data["backend"] != acpp::backend_key(config.backend)
        || data["device"] != config.device || data["models"] != json!(config.models)
    {
        return Err("generation_changed");
    }
    data["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).ok_or("probe_failed")
}

fn observe(root: &Path, build: Build, allow_live_probe: bool) -> Check<Observation> {
    let backend = build.backend();
    let _guard = acpp::try_one_at_a_time(acpp::backend_key(backend)).ok_or("busy")?;
    let server = SERVERS.running(backend).filter(|s| s.alive()).ok_or("not_running")?;
    let config = server.config();
    if config.exe != acpp::program(root, build).map_err(|_| "verification_failed")?.path
        || config.data_dir != root.join("logs").join(build.folder())
        || config.device != 0
    {
        return Err("generation_changed");
    }
    let port = local_port(config)?;
    if !allow_live_probe {
        return Err("probe_required");
    }
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never()).build().map_err(|_| "probe_failed")?;
    let (health, models) = tokio::runtime::Handle::current().block_on(async {
        tokio::time::timeout(Duration::from_millis(180), async {
            let health = read_json(&client, port, "health").await?;
            let models = read_json(&client, port, "v1/models?include_spec=true&include_params=true&include_session_params=true").await?;
            Ok::<_, &'static str>((health, models))
        }).await.map_err(|_| "timeout")?
    })?;
    if !server.alive() || !SERVERS.running(backend).is_some_and(|s| Arc::ptr_eq(&server, &s))
        || local_port(config)? != port
    {
        return Err("generation_changed");
    }
    crate::app::hub::device::observe(&server, &health, &models);
    Ok(Observation { config: config.clone(), health, models })
}

fn check_package(snapshot: &packages::Snapshot, build: Build, automatic: Build) -> Check<bool> {
    let Some(units) = snapshot.units() else { return Ok(false) };
    let component = speech_setup::build::component_for(build, automatic);
    let variant = super::Builds { audio: build, llama: build, qwen: None }.key(component);
    let mut found = units.iter().filter(|u| u.unit_id == component || Some(u.unit_id.as_str()) == variant);
    let Some(unit) = found.next() else { return Ok(false) };
    if found.next().is_some() {
        return Err("probe_failed");
    }
    snapshot.resolve(build, std::slice::from_ref(&unit.unit_id), &Default::default(), Default::default())
        .map(|_| true).map_err(|error| match error.downcast_ref::<speech_setup::package_catalogue::Error>().map(|e| e.code) {
            Some("unsupported_abi" | "dependency_abi") => "incompatible_abi",
            Some("unsupported_protocol") => "unknown_schema",
            _ => "probe_failed",
        })
}

fn parameters(entry: &ModelEntry, observation: &Observation) -> Check<(Vec<String>, Vec<String>)> {
    let health = &observation.health;
    let models = &observation.models;
    // No versioned wire format is pinned. Only the legacy data/id/params contract is known.
    if health.get("schema").is_some() || models.get("schema").is_some() {
        return Err("unknown_schema");
    }
    if health["backend"].as_str().ok_or("unknown_schema")? != acpp::backend_key(observation.config.backend) {
        return Err("backend_conflict");
    }
    if health.get("status").is_some_and(|status| status != "ok") {
        return Err("probe_failed");
    }
    let data = models["data"].as_array().ok_or("unknown_schema")?;
    let mut matching = data.iter().filter(|m| m["id"].as_str() == Some(entry.id.as_str()));
    let model = matching.next().ok_or("model_missing")?;
    if matching.next().is_some() || model.get("schema").is_some() {
        return Err("unknown_schema");
    }
    if model.get("backend").is_some_and(|b| b != &health["backend"]) {
        return Err("backend_conflict");
    }
    if entry.requires_ultra() && (model["loaded"] != true || model["native_vad"] != true
        || model["family"] != entry.family || model["task"] != "asr" || model["mode"] != json!(entry.mode)
        || health["status"] != "ok")
    {
        return Err("unsupported_mode");
    }
    if entry.family == "index_tts2" && (model["family"] != "index_tts2" || model["task"] != "tts"
        || model["mode"] != "offline" || health["status"] != "ok")
    {
        return Err("unsupported_mode");
    }
    if entry.family == "mat_tts_v3" && (model["family"] != entry.family || model["task"] != "tts"
        || model["mode"] != "streaming" || health["status"] != "ok")
    {
        return Err("unsupported_mode");
    }
    if entry.family == "smart_turn" && (model["family"] != entry.family || model["task"] != "turn"
        || model["mode"] != "offline" || health["status"] != "ok")
    {
        return Err("unsupported_mode");
    }
    if model.get("mode").is_some_and(|mode| mode != &json!(entry.mode))
        || model.get("task").is_some_and(|task| task != entry.task.as_str())
        || model.get("family").is_some_and(|family| family != entry.family.as_str())
    {
        return Err("unsupported_mode");
    }
    let mut session = Vec::<String>::new();
    let mut request = Vec::new();
    // New servers return unqualified session keys, separately from request options.
    // Do not grant a session capability just because a request uses the same word.
    let split = model.get("session_params").is_some();
    if split {
        for param in model["session_params"].as_array().ok_or("unknown_schema")? {
            let name = param["name"].as_str().filter(|s| !s.is_empty()).ok_or("unknown_schema")?;
            let family = entry.family.as_str();
            let key = match (family, name) {
                ("audio8_tts", "incremental_streaming") => name.to_owned(),
                ("gigaam_asr", "future_context_ms" | "vad_model_path")
                | ("nemotron_3_diar", "pre_encode_block_frames" | "graph_arena_mb" | "weight_context_mb" | "latency_profile")
                | ("parakeet_tdt", "offline_mode")
                | ("qwen3_tts", "perf_mode" | "voice_prompt_cache_slots") => format!("{family}.{name}"),
                _ => continue,
            };
            if session.contains(&key) { return Err("unknown_schema"); }
            session.push(key);
        }
    }
    for param in model["params"].as_array().ok_or("unknown_schema")? {
        let name = param["name"].as_str().filter(|s| !s.is_empty()).ok_or("unknown_schema")?;
        let group = match (entry.family.as_str(), name) {
            ("audio8_tts", "incremental_streaming") | ("qwen3_tts", "qwen3_tts.perf_mode"
                | "qwen3_tts.voice_prompt_cache_slots")
            | ("gigaam_asr", "gigaam_asr.future_context_ms" | "gigaam_asr.vad_model_path")
            | ("parakeet_tdt", "parakeet_tdt.offline_mode") if !split => &mut session,
            ("nemotron_3_diar", "nemotron_3_diar.pre_encode_block_frames" | "nemotron_3_diar.graph_arena_mb"
                | "nemotron_3_diar.weight_context_mb" | "nemotron_3_diar.latency_profile") if !split => &mut session,
            ("nemotron_3_diar", "speaker_threshold") | ("smart_turn", "threshold")
            | ("cohere_asr2", "return_timestamps") | ("parakeet_tdt", "hotwords" | "hotwords_score") => &mut request,
            ("gigaam_asr", "endpoint_silence_ms") if entry.mode == Mode::Streaming => &mut request,
            ("gigaam_asr", "audio_chunk_mode" | "audio_chunk_duration_sec") if entry.mode == Mode::Offline => &mut request,
            ("mat_tts_v3", "seed" | "gender" | "emotion" | "style" | "prev_text" | "ref_mode")
            | ("index_tts2", "trim_tail_noise")
            | ("audio8_tts", "stream_chunk_frames" | "seed") | ("qwen3_tts", "text_conditioning_mode")
            | ("crisperwhisper", "transcription_mode" | "return_timestamps")
            | ("gigaam_asr", "return_timestamps") => &mut request,
            _ => continue,
        };
        if !group.iter().any(|s| s == name) {
            group.push(name.to_owned());
        }
    }
    Ok((session, request))
}

fn inspect(row: &mut Value, entry: &ModelEntry, build: Build, observation: Check<&Observation>) -> Check<()> {
    let observation = observation?;
    if observation.config.backend != build.backend() {
        return Err("backend_conflict");
    }
    let mut matching = observation.config.models.iter().filter(|m| m.id == entry.id);
    let registered = matching.next().ok_or("model_missing")?;
    if matching.next().is_some() || registered.path != entry.path || registered.family != entry.family
        || registered.load_options != entry.load_options || registered.session_options != entry.session_options
    {
        return Err("generation_changed");
    }
    if registered.mode != entry.mode || registered.task != entry.task {
        return Err("unsupported_mode");
    }
    let (session, request) = parameters(entry, observation)?;
    if entry.requires_ultra() {
        row["native_vad"] = true.into();
    }
    if entry.family == "mat_tts_v3" {
        acpp::mat3::verify_build(build, entry, &observation.config.exe, &observation.health, &request)
            .map_err(|error| {
                tracing::warn!("Mat-TTS: {error}");
                "unsupported_build"
            })?;
    }
    row["running"] = true.into();
    row["backend"] = json!(acpp::backend_key(build.backend()));
    row["actual_device"] = json!(observation.config.device);
    row["session_params"] = json!(session);
    row["request_params"] = json!(request);
    if entry.mode == Mode::Streaming && entry.id == acpp::AUDIO8
        && !request.iter().any(|s| s == "stream_chunk_frames")
    {
        return Err("unsupported_mode");
    }
    if entry.mode == Mode::Streaming && entry.family == "gigaam_asr"
        && !session.iter().any(|s| s == "gigaam_asr.future_context_ms")
    {
        return Err("unsupported_mode");
    }
    Ok(())
}

pub(crate) fn route(engine: &str, family: &str, model: &str, task: &str, mode: Mode, selected: bool) -> Value {
    json!({
        "engine": engine, "family": family, "model": model, "task": task, "mode": mode,
        "backend": null, "available": false, "installed": false, "selected": selected,
        "running": false, "release_id": null, "protocol": null, "abi": null, "generation": null, "files": null,
        "requested_backend": null, "planned_backend": null, "requested_device": null, "actual_device": null,
        "session_params": [], "request_params": [], "usable": false, "reason": null,
        "requestedTargetId": null, "plannedTargetId": null, "runningTargetId": null,
        "pendingTargetId": null, "restartRequired": null, "revision": null,
    })
}

pub(crate) fn gemma_route(model: &models::Gemma, task: &str, selected: bool) -> Value {
    let mut row = route("llama.cpp", "gemma4-12b", model.unit, task, Mode::Offline, selected);
    // Archive hashes alone do not certify the extracted executable and model ABI.
    let reason = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "missing_contract"
    } else {
        "missing_release"
    };
    row["reason"] = reason.into();
    targets::unverified(&mut row, reason);
    row
}

fn response(mut routes: Vec<Value>) -> Value {
    engines::profiles::describe(&mut routes);
    json!({
        "schema": 1,
        "inventory": { "audio_cpp_families": AUDIO, "transcribe_cpp_variants": TRANSCRIBE },
        "routes": routes,
    })
}

pub(crate) fn audio_specs() -> Vec<(&'static str, &'static str, &'static str, Mode)> {
    use acpp::*;
    use Mode::{Offline, Streaming};
    let mut specs = vec![
        (CRISPERWHISPER, "crisperwhisper", "asr", Offline),
        ("langid", "voxlingua107", "cls", Offline),
        ("silero-vad", "silero_vad", "vad", Streaming),
        (DIAR, "nemotron_3_diar", "diar", Offline),
        (HIGGS, "higgs_audio_tts", "clon", Streaming),
        (SUPERTONIC, "supertonic", "tts", Streaming),
        (AUDIO8, "audio8_tts", "tts", Streaming),
        (VOXCPM2, "voxcpm2", "tts", Offline),
        (SMART_TURN, "smart_turn", "turn", Offline),
        (qwen::ENGINE, "qwen3_tts", "tts", Streaming),
        (qwen::ENGINE_STRESS, "qwen3_tts", "tts", Streaming),
    ];
    for id in SERVER_ASR {
        let family = match id {
            PARAKEET | ULTRA => "parakeet_tdt",
            NEMOTRON => "nemotron_asr",
            GIGAAM | GIGAAM_MULTILINGUAL => "gigaam_asr",
            _ => continue,
        };
        specs.push((id, family, "asr", Offline));
        if let Some(live) = live_id(id) {
            specs.push((live, family, "asr", Streaming));
        }
    }
    specs
}

fn collect(root: &Path, library: &Path, selection: &Value) -> Value {
    collect_paths(root, library, selection, None)
}

pub(crate) fn recognition(root: &Path, library: &Path, model: &str, generation: &Path) -> Result<Value, String> {
    use engines::profiles::analysis;
    if let Some(id) = analysis::asset(model).map(|source| source.id()).or_else(||
        [acpp::PARAKEET, acpp::GIGAAM, acpp::GIGAAM_MULTILINGUAL].into_iter().find(|id| *id == model)) {
        let job = match crate::jobs::current_components() {
            Some(job) => job,
            None => crate::model_storage::sessions(root).pin().map_err(|e| e.to_string())?,
        };
        let (entry, _lease) = analysis::registered_weights(id, &job)?;
        if !entry.path.starts_with(generation) { return Err("generation_changed".into()); }
        let stage = models::audio_stage(&entry.task);
        let build = acpp::build_for(models::server_choice(library, stage))?;
        analysis::prepare(root, library, id, build, &entry.path, job)?;
        return planned_capabilities(root, library, &entry);
    }
    let diar = acpp::diar_onnx(generation);
    let entries = acpp::server_models(generation, None, diar.is_file().then_some(diar.as_path()));
    let entry = entries.iter().find(|entry| entry.id == model).ok_or("artifact_missing")?;
    planned_capabilities(root, library, entry)
}

#[cfg(speech_profile = "index_tail")]
pub(crate) fn index_ready(root: &Path, library: &Path) -> bool {
    let Ok(selection) = models::try_load_selection(library) else { return false };
    let mut caps = collect_paths(root, library, &selection, None);
    engines::profiles::packages::publish(root, library, &mut caps);
    let Some(routes) = caps["routes"].as_array_mut() else { return false };
    engines::profiles::describe(routes);
    routes.iter().any(|row| row["model"] == engines::profiles::INDEX_MODEL && row["selectable"] == true)
}

#[cfg(speech_profile = "index_tail")]
pub(crate) fn refresh_index(root: &Path, library: &Path, settings: &Value) -> Value {
    let mut caps = collect_paths(root, library, settings, None);
    engines::profiles::packages::publish(root, library, &mut caps);
    caps
}

pub(crate) fn synthesis(root: &Path, library: &Path, entry: &ModelEntry) -> Result<Value, String> {
    planned_capabilities(root, library, entry)
}

pub(crate) fn refresh_analysis(root: &Path, library: &Path, settings: &Value, entry: &ModelEntry) -> Value {
    let mut caps = collect_paths(root, library, settings, Some(entry));
    engines::profiles::packages::publish(root, library, &mut caps);
    caps
}

fn planned_capabilities(root: &Path, library: &Path, entry: &ModelEntry) -> Result<Value, String> {
    let selection = models::try_load_selection(library).map_err(|e| e.to_string())?;
    let mut caps = collect_paths(root, library, &selection, Some(entry));
    if let Some(reason) = caps["reason"].as_str() {
        return Err(reason.into());
    }
    engines::profiles::packages::publish(root, library, &mut caps);
    Ok(caps)
}

pub(crate) fn check_speech(config: &ServerConfig, expected: &ModelEntry, row: &mut Value,
    build: Build, cancel: &std::sync::atomic::AtomicBool) -> Result<(), String>
{
    let observation = speech_observation(config, cancel)?;
    inspect(row, expected, build, Ok(&observation))?;
    row["reason"] = Value::Null;
    row["usable"] = true.into();
    Ok(())
}

/// The installed package authorizes bytes, not a voice. Check the selected
/// server instance before sending it any text, paths or reference audio.
pub(crate) fn check_voice(config: &ServerConfig, expected: &ModelEntry, build: Build,
    cancel: &std::sync::atomic::AtomicBool) -> Result<(), String>
{
    let observation = speech_observation(config, cancel)?;
    voice_contract(&observation, expected, build).map_err(str::to_owned)
}

fn voice_contract(observation: &Observation, entry: &ModelEntry, build: Build) -> Check<()> {
    inspect(&mut json!({}), entry, build, Ok(observation))?;
    let required: &[&str] = match (entry.id.as_str(), entry.family.as_str()) {
        ("voxcpm2", "voxcpm2") => &["max_tokens", "seed", "num_inference_steps", "guidance_scale",
            "retry_badcase", "ultimate_clone", "reference_text"],
        ("fish-audio", "fish_audio") if matches!(build, Build::Cuda12 | Build::Cuda13) =>
            &["max_tokens", "seed", "reference_text"],
        _ => return Err("unsupported_voice"),
    };
    let model = observation.models["data"].as_array().and_then(|rows|
        rows.iter().find(|row| row["id"] == entry.id)).ok_or("model_missing")?;
    // A lazy server can truthfully report loaded=false. The configured entry,
    // device and advertised session/request surface must already match.
    if observation.health["status"] != "ok" || model["configured"] != true
        || model["device"] != observation.config.device || model["family"] != entry.family
        || model["mode"] != "offline" || model["task"] != "tts"
        || model["path"].as_str().map(Path::new) != Some(entry.path.as_path())
    {
        return Err("generation_changed");
    }
    let advertises = |group: &str, name: &str| model[group].as_array().is_some_and(|params|
        params.iter().filter(|p| p["name"] == name).count() == 1);
    if !required.iter().all(|name| advertises("params", name))
        || !entry.session_options.keys().all(|key| key.strip_prefix("fish_audio.")
            .is_some_and(|name| advertises("session_params", name)))
    {
        return Err("unsupported_mode");
    }
    Ok(())
}

#[test]
fn voice_requires_the_configured_offline_model_and_its_options_before_synthesis() {
    for (id, family, build) in [("voxcpm2", "voxcpm2", Build::Cpu), ("fish-audio", "fish_audio", Build::Cuda13)] {
        let mut entry = ModelEntry {
            id: id.into(), family: family.into(), task: "tts".into(), mode: Mode::Offline,
            path: "reviewed.gguf".into(), load_options: Default::default(), session_options: Default::default(),
            default_request_options: Default::default(), busy_timeout_ms: None, output_rate: None,
        };
        if family == "fish_audio" {
            entry.session_options.insert("fish_audio.codec_window_frames".into(), json!("32"));
        }
        let mut evidence = Observation {
            config: acpp::config(Path::new("fixture"), vec![entry.clone()], build),
            health: json!({"backend":acpp::backend_key(build.backend()),"status":"ok"}),
            models: json!({"data":[{"id":id,"family":family,"mode":"offline","task":"tts",
                "configured":true,"device":0,"loaded":false,"path":"reviewed.gguf",
                "params":[{"name":"seed"},{"name":"max_tokens"},{"name":"reference_text"},
                    {"name":"ultimate_clone"},{"name":"num_inference_steps"},{"name":"guidance_scale"},
                    {"name":"retry_badcase"}],"session_params":[{"name":"codec_window_frames"}]}]}),
        };
        voice_contract(&evidence, &entry, build).unwrap();
        for (field, value) in [("family",json!("other")), ("mode",json!("streaming")), ("device",json!(1)),
            ("configured",json!(false)), ("path",json!("other.gguf")), ("params",json!([]))]
        {
            let old = std::mem::replace(&mut evidence.models["data"][0][field], value);
            assert!(voice_contract(&evidence, &entry, build).is_err(), "{id}: {field}");
            evidence.models["data"][0][field] = old;
        }
        if family == "fish_audio" {
            evidence.models["data"][0]["session_params"] = json!([]);
            assert!(voice_contract(&evidence, &entry, build).is_err());
        }
        evidence.health["backend"] = json!("vulkan");
        assert_eq!(voice_contract(&evidence, &entry, build), Err("backend_conflict"));
    }
}

pub(crate) fn check_mat3(server: &Arc<acpp_server::Server>, expected: &ModelEntry, build: Build,
    cancel: &std::sync::atomic::AtomicBool) -> Result<(), String>
{
    let config = acpp::instance_config(server)?;
    let observation = speech_observation(&config, cancel)?;
    inspect(&mut json!({}), expected, build, Ok(&observation))?;
    crate::app::hub::device::observe(server, &observation.health, &observation.models);
    Ok(())
}

fn speech_observation(config: &ServerConfig, cancel: &std::sync::atomic::AtomicBool) -> Result<Observation, String> {
    let port = local_port(config)?;
    let read = |endpoint: &str| -> Result<Value, String> {
        let bytes = acpp::request_local(&format!("http://127.0.0.1:{port}/{endpoint}"), None,
            Duration::from_secs(2), cancel)?;
        if bytes.len() > LIMIT { return Err("probe_failed".into()); }
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    };
    Ok(Observation { config: config.clone(), health: read("health")?,
        models: read("v1/models?include_spec=true&include_params=true&include_session_params=true")? })
}

fn inspect_analysis(row: &mut Value, root: &Path, library: &Path, build: Build, id: &'static str,
    expected: Option<&ModelEntry>) -> Check<()> {
    let snapshot = crate::model_storage::sessions(root).pin().map_err(|_| "verification_failed")?;
    if !snapshot.belongs_to(root, library) { return Err("selection_changed"); }
    let (mut entry, generation) = engines::profiles::analysis::inspect_weights(id, &snapshot)?;
    if expected.is_some_and(|planned| *planned != entry) { return Err("generation_changed"); }
    let program = acpp::program_in(&snapshot, build).map_err(|_| "verification_failed")?;
    if !program.ready(root, build) { return Err("artifact_missing"); }
    row["installed"] = true.into();
    row["available"] = true.into();
    row["generation"] = generation.into();
    let target = acpp::recognition_target(root, build, id, &snapshot).map_err(|_| "selection_changed")?;
    let lane = target.as_deref().unwrap_or(acpp::backend_key(build.backend()));
    let turn = acpp::detector_gate(id, lane);
    let _guard = acpp::try_one_at_a_time(turn.as_deref().unwrap_or(lane)).ok_or("busy")?;
    let resident = || acpp::DeviceSession::current(build, target.as_deref(), turn.as_deref());
    let server = resident().map_err(|_| "busy")?
        .filter(|s| s.alive()).ok_or("not_running")?;
    let config = server.config();
    let Some(current) = config.models.iter().find(|m| m.id == id) else { return Err("not_running") };
    if config.exe != program.path || config.backend != build.backend() {
        return Err("generation_changed");
    }
    if entry.family == "gigaam_asr" {
        if entry.mode == Mode::Streaming {
            let ms = current.session_options.get("gigaam_asr.future_context_ms")
                .and_then(Value::as_str).and_then(|v| v.parse().ok()).ok_or("invalid_parameter")?;
            entry = acpp::giga_live(id, &entry.path, None, ms)?;
        }
        let key = "gigaam_asr.vad_model_path";
        if current.session_options.contains_key(key) {
            let (generation, path) = snapshot.inspect_member("silero-vad", acpp::SILERO_MEMBER)
                .ok().flatten().ok_or("resource_unverified")?;
            row["silero_generation"] = json!(generation);
            entry.session_options.insert(key.into(), json!(path));
        }
    } else if id == engines::profiles::analysis::UNIFIED_LIVE || entry.family == "nemotron_3_diar" {
        // Session overrides are rechecked against the chosen preset on every open.
        entry.session_options.clone_from(&current.session_options);
    }
    if &entry != current { return Err("generation_changed"); }
    let config = acpp::instance_config(&server).map_err(|_| "generation_changed")?;
    let observed = speech_observation(&config, &std::sync::atomic::AtomicBool::new(false))
        .map_err(|_| "probe_failed")?;
    if !server.alive() || !resident().ok().flatten()
        .is_some_and(|same| Arc::ptr_eq(&same, &server)) {
        return Err("generation_changed");
    }
    inspect(row, &entry, build, Ok(&observed))?;
    row["runningTargetId"] = json!(target);
    crate::app::hub::device::observe(&server, &observed.health, &observed.models);
    Ok(())
}

#[cfg(speech_profile = "index_tail")]
fn inspect_index(row: &mut Value, root: &Path, library: &Path, build: Build, expected: Option<&ModelEntry>) -> Check<()> {
    let snapshot = crate::model_storage::sessions(root).pin().map_err(|_| "verification_failed")?;
    if !snapshot.belongs_to(root, library) { return Err("selection_changed"); }
    let (generation, path) = snapshot.inspect_member(engines::profiles::INDEX_PACKAGE, engines::profiles::INDEX_MEMBER)
        .map_err(|_| "verification_failed")?.ok_or("artifact_missing")?;
    let entry = engines::profiles::index_entry(&path);
    if expected.is_some_and(|planned| *planned != entry) { return Err("generation_changed"); }
    let program = acpp::program_in(&snapshot, build).map_err(|_| "verification_failed")?;
    if !program.ready(root, build) { return Err("artifact_missing"); }
    row["installed"] = true.into(); row["available"] = true.into(); row["generation"] = generation.into();
    let target = acpp::recognition_target(root, build, engines::profiles::INDEX_MODEL, &snapshot)
        .map_err(|_| "selection_changed")?;
    let lane = target.as_deref().unwrap_or(acpp::backend_key(build.backend()));
    let _guard = acpp::try_one_at_a_time(lane).ok_or("busy")?;
    let resident = || acpp::DeviceSession::current(build, target.as_deref(), None);
    let server = resident().map_err(|_| "busy")?.filter(|s| s.alive()).ok_or("not_running")?;
    if server.config().exe != program.path || server.config().backend != build.backend()
        || !server.config().models.iter().any(|candidate| candidate == &entry) {
        return Err("generation_changed");
    }
    let config = acpp::instance_config(&server).map_err(|_| "generation_changed")?;
    let observed = speech_observation(&config, &std::sync::atomic::AtomicBool::new(false)).map_err(|_| "probe_failed")?;
    if !server.alive() || !resident().ok().flatten().is_some_and(|same| Arc::ptr_eq(&same, &server)) {
        return Err("generation_changed");
    }
    inspect(row, &entry, build, Ok(&observed))?;
    row["runningTargetId"] = json!(target);
    crate::app::hub::device::observe(&server, &observed.health, &observed.models);
    Ok(())
}

fn collect_paths(root: &Path, library: &Path, selection: &Value, planned: Option<&ModelEntry>) -> Value {
    use acpp::*;
    use models::AsrChoice;

    let selected = if crate::app::recognition::tinyasr_requested(selection, "") {
        "tinyasr"
    } else { match models::resolve_asr_choice(root, library, selection) {
        AsrChoice::TinyAsr(_) => "tinyasr",
        AsrChoice::CrisperWhisper { .. } => CRISPERWHISPER,
        AsrChoice::Server { model, .. } => model.id,
    }};
    let local_asr = !models::openrouter_asr_on(library);
    let mut routes = Vec::new();
    for task in ["llm", "vision"] {
        let local = models::llm_backend(library, task) == models::LlmBackend::Local;
        for model in models::GEMMA {
            routes.push(gemma_route(model, task, local && selection["mt"] == model.quant));
        }
    }
    let diar = diar_onnx(library);
    let higgs = higgs_gguf(library);
    let mut entries = server_models(library, higgs.is_file().then_some(higgs.as_path()),
        diar.is_file().then_some(diar.as_path()));
    let quant = models::qwen_quant(library);
    for stress in [false, true] {
        entries.extend(qwen::server_model(library, &quant, stress));
    }
    let engines = engines::all();
    let snapshot = packages::Snapshot::current();
    let inventory = engines::hw::local_inventory();
    let devices = targets::Devices::from_inventory(&inventory);
    let automatic = devices.build("auto").expect("auto always names a build");
    let resolve = |stage| {
        let choice = models::server_choice(library, stage);
        let build = devices.build(choice);
        (choice, build, build.and_then(|build| {
            let program = acpp::program(root, build).map_err(|_| "verification_failed")?;
            if program.managed { Ok(true) } else { check_package(&snapshot, build, automatic) }
        }))
    };
    let asr = resolve("asr_backend");
    let diarization = resolve("diar_backend");
    let vad = resolve("vad_backend");
    let language = resolve("langid_backend");
    let speech = resolve("tts_backend");
    let mut observations = Vec::<(Build, bool, Check<Observation>)>::new();
    let stage = |task: &str| match task {
        "asr" => asr,
        "diar" => diarization,
        "cls" => language,
        "vad" => vad,
        _ => speech,
    };
    use engines::profiles::analysis;
    let registered = analysis::assets().map(|a| (a.id(), a.route.family, a.route.task, a.route.mode));
    let profile_tts = engines::profiles::slots::tts_models()
        .map(|route| (route.model, route.family, route.task, route.mode));
    for (id, family, task, mode) in audio_specs().into_iter().chain(registered).chain(profile_tts) {
        if planned.is_some_and(|entry| entry.id != id) { continue; }
        let canonical = analysis::asset(id).map_or(id, |a| a.route.model);
        let mut row = route("audio.cpp", family, canonical, task, mode, local_asr && id == selected);
        if let Some(engine) = engines.iter().find(|e| e.id == id) {
            row["needs_voice"] = json!(engine.needs_voice);
            row["languages"] = json!(engine.languages);
        } else {
            row["languages"] = Value::Null;
            row["languageReason"] = json!("languages_unknown");
        }
        let registered = analysis::registered_id(&row);
        if registered.is_some() {
            row["analysisProfile"] = true.into();
            analysis::describe_languages(&mut row);
        }
        let (choice, build, package) = stage(task);
        let result = (|| -> Check<()> {
            row["requested_backend"] = json!(choice);
            let build = build?;
            row["planned_backend"] = json!(backend_key(build.backend()));
            package?;
            if let Some(id) = registered {
                return inspect_analysis(&mut row, root, library, build, id, planned);
            }
            #[cfg(speech_profile = "index_tail")]
            if id == engines::profiles::INDEX_MODEL {
                return inspect_index(&mut row, root, library, build, planned);
            }
            let bound;
            let entry = if id == AUDIO8 {
                let path = engines::audio8::resolved(root, library).map_err(|_| "verification_failed")?;
                if !path.is_file() { return Err("artifact_missing"); }
                if planned.is_some_and(|p| p.path != path) { return Err("generation_changed"); }
                bound = ModelEntry::audio8_tts(AUDIO8, &path);
                planned.unwrap_or(&bound)
            } else {
                planned.or_else(|| entries.iter().find(|m| m.id == id)).ok_or("artifact_missing")?
            };
            if entry.family != family || entry.task != task || entry.mode != mode {
                return Err("unsupported_mode");
            }
            if !acpp::program(root, build).map_err(|_| "verification_failed")?.ready(root, build)
            {
                return Err("artifact_missing");
            }
            row["installed"] = true.into();
            row["available"] = true.into();
            // The current resident may belong to a different session. Probe the bound
            // configuration under the speech gate, not the one being replaced.
            let recognition_probe = planned.is_some() && matches!(task, "asr" | "diar");
            if planned.is_some() && !recognition_probe { return Err("not_running"); }
            let probe = recognition_probe;
            let observation = match observations.iter().position(|(key, active, _)| *key == build && *active == probe) {
                Some(index) => &observations[index].2,
                None => {
                    observations.push((build, probe, observe(root, build, probe)));
                    &observations.last().unwrap().2
                }
            };
            let observation = observation.as_ref().map_err(|reason| *reason)?;

            inspect(&mut row, entry, build, Ok(observation))
        })();
        row["usable"] = result.is_ok().into();
        if matches!(result, Err("unsupported_mode" | "backend_conflict")) {
            row["available"] = false.into();
        }
        row["reason"] = json!(result.err());
        routes.push(row);
    }
    let external = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some();
    #[cfg(speech_profile = "tinyasr")]
    let native = engines::tinyasr::snapshot(root, library).ok();
    #[cfg(speech_profile = "tinyasr")]
    for &(unit, _, _) in crate::app::component_sessions::tinyasr::PACKS {
        let preferred = selection["tinyasr_pack"].as_str().filter(|id| *id != "auto")
            .unwrap_or(crate::app::component_sessions::tinyasr::FILE_MODEL);
        routes.extend(tinyasr_pack_routes(native.as_ref(), unit, local_asr && selected=="tinyasr" && preferred==unit,
            asr.0,asr.1));
    }
    for row in routes.iter_mut().filter(|row| row["engine"] == "audio.cpp" || row["engine"] == "tinyasr") {
        // Device revisions include the address; selection also needs the published targets.
        row["route_id"] = engines::profiles::route_id(row).into();
        let (_, build, package) = stage(row["task"].as_str().expect("audio task"));
        devices.publish(row, build, package, external, snapshot.digest());
        if (row["analysisProfile"] == true || row["model"] == "index_tts2") && row["usable"] == true {
            if let Some(proposed) = row["route_id"].as_str().and_then(acpp::probe_target) {
                row["plannedTargetId"] = json!(proposed);
            }
            let target = row["targets"].as_array().and_then(|targets| targets.iter()
                .find(|target| target["targetId"] == row["plannedTargetId"]));
            if let Some(target) = target.filter(|t| t["backend"] == row["backend"]
                    && t["state"] == "ready" && t["kind"] != "auto"
                    && (row["runningTargetId"] == t["targetId"]
                        || (row["runningTargetId"].is_null() && (t["slot"] == row["actual_device"]
                            || (t["kind"] == "cpu" && row["actual_device"] == 0))))) {
                row["runningTargetId"] = target["targetId"].clone();
            } else {
                row["usable"] = false.into();
                row["reason"] = json!("target_conflict");
            }
        }
    }
    #[cfg(speech_profile = "deformer")]
    for model in engines::profiles::INSTRUMENT_MODELS {
        let mut row = route("audio.cpp", "deformer", model, "sep", Mode::Offline, false);
        targets::unverified(&mut row, "missing_release");
        routes.push(row);
    }
    if snapshot.digest() != packages::Snapshot::current().digest()
        || !Arc::ptr_eq(&inventory, &engines::hw::local_inventory())
    {
        let mut stale = response(Vec::new());
        stale["reason"] = "generation_changed".into();
        return stale;
    }
    #[cfg(speech_profile = "tinyasr")]
    if let Some(pin) = native.as_ref() {
        return engines::tinyasr::with_components(pin, || response(routes));
    }
    response(routes)
}

// audio.cpp supplies the runtime; each pack contributes one signed GGUF. No
// language pack should make any of its siblings look present or selected.
#[cfg(speech_profile = "tinyasr")]
pub(crate) fn tinyasr_pack_routes(job: Option<&crate::app::component_sessions::JobSnapshot>,
    unit: &str, selected: bool, choice: &str, build: Check<Build>) -> [Value; 2]
{
    use crate::app::component_sessions::tinyasr as packs;
    let mut routes = [Mode::Offline,Mode::Streaming].map(|mode| {
        let mut row = route("tinyasr","tinyasr",unit,"asr",mode,selected);
        row["languages"] = json!(packs::languages_for(unit));
        row["reason"] = packs::reason(unit).into();
        row["requested_backend"] = choice.into();
        match build {
            Ok(build) => row["planned_backend"] = engines::acpp::backend_key(build.backend()).into(),
            Err(reason) => row["reason"] = reason.into(),
        }
        if mode == Mode::Streaming {
            row["live_reason"] = row["reason"].clone();
            row["live_stage"] = Value::Null;
        }
        row
    });
    let Some(job) = job.filter(|job| packs::active(job,unit)) else { return routes; };
    let Ok(lease) = job.acquire(unit) else {
        for r in &mut routes { r["reason"]="verification_failed".into(); }
        return routes;
    };
    let Ok(files)=packs::profile_files(&lease) else {return routes};
    for row in &mut routes {
        row["installed"]=true.into();
        if build.is_err() {continue;}
        let release=packs::release(&lease);
        row["available"]=true.into();
        row["usable"]=true.into();
        row["acppOnDemand"]=true.into();
        row["backend"]=row["planned_backend"].clone();
        row["reason"]=Value::Null;
        row["live_reason"]=Value::Null;
        row["variant"]="q4_0".into();
        row["abi"]="gguf".into();
        row["protocol"]="tinyasr".into();
        row["release_id"]=release.into();
        row["generation"]=lease.generation().into();
        row["files"]=files.clone();
        row["restartRequired"]=false.into();
        row["packages"]=json!([{
            "unitId":unit, "generation":lease.generation(),
            "release_id":release, "protocol":"tinyasr", "abi":"gguf", "variant":"q4_0",
            "route_id":engines::profiles::route_id(row), "installed":true,"selected":true,
            "busy":packs::profile_busy(&lease), "restartRequired":false, "downloadBytes":0,
            "package":null, "files":files,"session":{},"request":{}
        }]);
    }
    routes
}

#[cfg(all(test,speech_profile = "tinyasr"))]
pub(crate) fn tinyasr_routes(snapshot:Option<&crate::app::component_sessions::JobSnapshot>,selected:bool)->[Value;2] {
    tinyasr_pack_routes(snapshot,crate::app::component_sessions::tinyasr::FILE_MODEL,selected,"cpu",Ok(Build::Cpu))
}

#[cfg(all(test,speech_profile = "tinyasr"))]
pub(crate) fn tinyasr_candidate() -> Value { tinyasr_routes(None,false)[0].clone() }

pub(crate) async fn snapshot(state: &crate::AppState, selection: Value) -> Value {
    let root = state.repo_root.clone();
    let library = state.models_root.clone();
    // Dub's registry lock can be held through startup of an unrelated backend.
    let work = tokio::task::spawn_blocking(move || collect(&root, &library, &selection));
    let reason = match tokio::time::timeout(Duration::from_millis(650), work).await {
        Ok(Ok(value)) => return value,
        Ok(Err(_)) => "probe_failed",
        Err(_) => "timeout",
    };
    let mut result = response(Vec::new());
    result["reason"] = reason.into();
    result
}
