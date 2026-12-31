use crate::engines::{hw, models};
use crate::app::bootstrap::hf_mirror_saved;
use crate::{setup, AppState};
use axum::extract::State;
use axum::Json;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::json;
use serde_json::Value;

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_ROUTES: Value;
    pub(super) static APPLE_RUNTIME: (acpp_server::ServerConfig, std::path::PathBuf);
}

pub(super) fn device_state(row: &mut Value, status: &super::component_sessions::devices::Status) {
    let intent = &status.requested;
    let current = &intent.request.requested_target_id;
    row["requestedTargetId"] = json!(current);
    row["deviceRevision"] = json!(intent.revision.to_string());
    if let Some(run) = status.running.first() {
        row["runningTargetId"] = json!(run.candidate.target_id);
    }
    row["pendingTargetId"] = json!(status.pending.then_some(current));
    row["restartRequired"] = json!(status.restart || row["restartRequired"] == true);
    let previous = if intent.confirmed.as_ref() == Some(&intent.request) {
        &intent.previous
    } else {
        &intent.confirmed
    };
    row["previousTargetId"] = json!(previous.as_ref().map(|request| &request.requested_target_id));
    row["confirmedTargetId"] = json!(status.planned.as_ref().map(|plan| &plan.candidate.target_id));
}

pub(super) async fn engine_capabilities(st: &AppState, selection: Value) -> Value {
    #[cfg(not(test))]
    let mut caps = crate::components::capabilities::snapshot(st, selection).await;
    #[cfg(test)]
    let mut caps = match TEST_ROUTES.try_with(Clone::clone) {
        Ok(value) => value,
        Err(_) => crate::components::capabilities::snapshot(st, selection).await,
    };
    let root = st.repo_root.clone();
    let library = st.models_root.clone();
    let verified = tokio::task::spawn_blocking(move || {
        crate::engines::profiles::packages::publish(&root, &library, &mut caps);
        let sessions = crate::model_storage::sessions(&root);
        let requests = sessions.requested_devices()?;
        if let Some(routes) = caps["routes"].as_array_mut() {
            for row in routes {
                let Some(route) = row["route_id"].as_str() else { continue };
                if requests.contains_key(route) {
                    let status = sessions.device_status(route)?;
                    device_state(row, &status);
                }
                for field in ["requestedTargetId", "plannedTargetId", "runningTargetId",
                    "pendingTargetId", "previousTargetId", "confirmedTargetId"] {
                    anyhow::ensure!(row[field].is_null() || row[field].as_str().is_some_and(super::endpoints::valid_target),
                        "invalid_device_identity");
                }
                if let Some(targets) = row["targets"].as_array() {
                    anyhow::ensure!(targets.iter().all(|t| t["targetId"].as_str().is_some_and(super::endpoints::valid_target)),
                        "invalid_device_identity");
                }
            }
        }
        Ok::<_, anyhow::Error>(caps)
    }).await;
    match verified {
        Ok(Ok(caps)) => caps,
        _ => json!({"schema":1,"routes":[],"reason":"verification_failed"}),
    }
}

pub(super) async fn capabilities(State(st): State<AppState>) -> Json<Value> {
    let o = &st.opts;
    let ffmpeg = which_ffmpeg(&st).await;
    // Текущий выбор вариантов (active.json) — фронт рисует по нему селекторы движка/модели/кванта ASR.
    // Без секретов: вместо ключа OpenRouter и пароля прокси — флаги or_key_set / proxy_password_set.
    let mut sel = crate::speech::floor_settings::with_defaults(crate::app::cloud_tts::with_defaults(models::public_selection(&st.models_root)));
    if sel.get("higgs_model").is_some() {
        let selection = sel.clone();
        match tokio::task::spawn_blocking(move || models::custom_higgs::status(&selection)).await {
            Ok(Some(error)) => sel["higgs_model_error"] = error.into(),
            Ok(None) => {}
            Err(_) => sel["higgs_model_error"] = t!("render-model-changed").into(),
        }
    }
    // Языки контента = полный набор Whisper (99). Единый источник — dub_translate::WHISPER_LANGS.
    let langs: Vec<&str> = dub_translate::WHISPER_LANGS.iter().map(|(c, _)| *c).collect();
    let tts_provider = models::tts_provider(&st.models_root);
    let chosen = |key: &str| sel.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let tts = match tts_provider {
        "openrouter" => chosen("or_tts_model"),
        "google" => chosen("google_tts_model"),
        _ => o.tts_model.to_string(),
    };
    let llm_provider = models::llm_backend(&st.models_root, "llm");
    let llm = match llm_provider {
        models::LlmBackend::Local => models::resolve_mt(&st.models_root, &models::load_selection(&st.models_root)).0.to_string_lossy().into_owned(),
        models::LlmBackend::Server => models::server_model(&st.models_root, "llm"),
        models::LlmBackend::OpenRouter => models::openrouter_model(&st.models_root, "llm"),
        models::LlmBackend::Agent => String::new(),
    };
    let engine_capabilities = engine_capabilities(&st, sel.clone()).await;
    Json(json!({
        "engine_capabilities": engine_capabilities,
        "device": o.device,
        "tts_quant": o.tts_quant,
        "asr_model": o.asr_model,
        "asr_label": if super::asr::tinyasr_requested(&sel, "") {
            format!("TinyASR (audio.cpp, {})", models::backend(&sel, "asr_backend"))
        } else {
            models::resolve_asr_choice(&st.repo_root, &st.models_root, &models::load_selection(&st.models_root)).label()
        },
        "models": {
            "asr": o.asr_model,
            "llm": llm,
            "vision": o.mmproj_path.to_string_lossy(),
            "tts": tts,
        },
        // the voicing model is `models.tts`: the local engine's, or the OpenRouter or Google model id
        "tts_provider": tts_provider,
        // the assistant's model is `models.llm`: a Gemma file, the server's or OpenRouter's model id, none for the agent
        "llm_provider": llm_provider.as_str(),
        "ffmpeg": ffmpeg,
        "languages": langs,
        "modes": ["speech","listening"],
        // ASR: parakeet | nemotron | gigaam | whisper (CrisperWhisper 2.0 turbo).
        "selection": sel,
        "asr_engines": if super::component_sessions::tinyasr::supported_host() {
            vec!["tinyasr","parakeet","nemotron","gigaam","whisper"]
        } else { vec!["parakeet","nemotron","gigaam","whisper"] },
        // Видимые лимиты RAM (настройки, не авто-магия): против OOM на слабой памяти. "0" = авто (дефолт).
        "llama_ubatches": ["0","512","256","128"],      // prefill-батч Gemma (меньше = меньше RAM)
        "higgs_ref_secs_opts": ["12","8","6","4"],       // длина реф-клипа клона (сек; <12 спасает 32ГБ)
    }))
}

pub(super) fn apple_silicon() -> bool {
    #[cfg(test)]
    if APPLE_RUNTIME.try_with(|_| ()).is_ok() {
        return true;
    }
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

pub(super) async fn apple_models(st: &AppState) -> Result<(Vec<String>, Option<String>), String> {
    use crate::engines::acpp;
    let root = st.repo_root.clone();
    let library = st.models_root.clone();
    #[cfg(test)]
    let fixture = APPLE_RUNTIME.try_with(|(config, _)| config.clone()).ok();
    #[cfg(not(test))]
    let fixture: Option<acpp_server::ServerConfig> = None;
    tokio::task::spawn_blocking(move || {
        let selection = models::try_load_selection(&library).map_err(|e| e.to_string())?;
        let mut ready = Vec::new();
        if let Ok(build) = acpp::build_for(models::server_choice(&library, "tts_backend")) {
            let server = acpp_server::SERVERS.running(build.backend()).filter(|s| s.alive());
            let config = fixture.as_ref().or_else(|| server.as_ref().map(|s| s.config()));
            if let Some(config) = config.filter(|c| acpp::program(&root, build).is_ok_and(|p| p.path == c.exe)
                && c.data_dir == root.join("logs").join(build.folder())) {
                let higgs = acpp::higgs_gguf(&library);
                let mut entries = acpp::server_models(&library, higgs.is_file().then_some(higgs.as_path()), None);
                for stress in [false, true] {
                    entries.extend(speech_engines::qwen::server_model(&library, &models::qwen_quant(&library), stress));
                }
                if let Ok(path) = crate::engines::audio8::resolved(&root, &library) {
                    if path.is_file() {
                        entries.retain(|m| m.id != acpp::AUDIO8);
                        entries.push(acpp_server::ModelEntry::audio8_tts(acpp::AUDIO8, &path));
                    }
                }
                for engine in crate::engines::for_window_at(&root, &library) {
                    if engine.unavailable.is_some() { continue; }
                    let Some(entry) = entries.iter().find(|m| m.id == engine.id) else { continue };
                    if !config.models.iter().any(|m| m.id == entry.id) { continue; }
                    let mut row = json!({});
                    match crate::components::capabilities::check_speech(config, entry, &mut row, build,
                        &std::sync::atomic::AtomicBool::new(false)) {
                        Ok(()) => ready.push(entry.id.clone()),
                        Err(error) => tracing::warn!("{} unconfirmed: {error}", entry.id),
                    }
                }
                if server.is_some_and(|s| !s.alive() || !acpp_server::SERVERS.running(build.backend())
                    .is_some_and(|current| std::sync::Arc::ptr_eq(&s, &current))) {
                    ready.clear();
                }
            }
        }
        let mut llm = None;
        if selection["llm_provider"] == "server" {
            let model = models::server_model(&library, "llm");
            if let Some(url) = models::assistant_server_url(&selection).filter(|url|
                !model.is_empty() && reqwest::Url::parse(url).is_ok_and(|u|
                    matches!(u.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")))) {
                let endpoint = format!("{}/v1/models", dub_llm::server_base(url));
                let reply = acpp::request_local(&endpoint, None, std::time::Duration::from_secs(2),
                    &std::sync::atomic::AtomicBool::new(false))
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()));
                match reply {
                    Ok(body) if body["data"].as_array().is_some_and(|rows| rows.iter().any(|m| m["id"] == model)) =>
                        llm = Some(model),
                    Ok(_) => tracing::warn!("local LLM not listed"),
                    Err(error) => tracing::warn!("local LLM unconfirmed: {error}"),
                }
            }
        }
        let current = models::try_load_selection(&library).map_err(|e| e.to_string())?;
        if !models::same_selection_except_dictation_language(&current, &selection) {
            return Err("selection_changed".into());
        }
        Ok((ready, llm))
    }).await.map_err(|e| e.to_string())?
}

pub(super) async fn which_ffmpeg(st: &AppState) -> bool {
    #[cfg(test)]
    if let Ok(path) = APPLE_RUNTIME.try_with(|(_, path)| path.clone()) {
        use crate::audio::media::smoke;
        return smoke::ffmpeg_dir(&st.repo_root, &[path], smoke::matching_version).is_ok();
    }
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return setup::ffmpeg_on_path();
    }
    let root = st.repo_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        let snapshot = crate::audio::media::tool_snapshot(&root)?;
        crate::audio::media::media_directory(Some(&root), Some(&snapshot))
    }).await.map_err(|error| error.to_string()).and_then(|result| result);
    match result {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!("ffmpeg unavailable: {error}");
            false
        }
    }
}

/// PUT /settings/hf-mirror {"source":"official"|"mirror"}: where huggingface.co downloads go (official host or
/// hf-mirror.com). Persisted in active.json and applied at once to the downloader; HF_ENDPOINT always wins over it.
pub(super) async fn set_hf_mirror_source(State(st): State<AppState>, Json(body): Json<Value>) -> impl IntoResponse {
    let source = body.get("source").and_then(Value::as_str).unwrap_or("");
    if !matches!(source, "official" | "mirror") {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_hf_mirror", "detail": "source must be official or mirror" })));
    }
    if let Err(e) = models::set_selection(&st.models_root, "hf_mirror", source) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "store_failed", "detail": format!("{e}") })));
    }
    setup::set_hf_mirror(source == "mirror" || std::env::var_os("HF_ENDPOINT").is_some());
    (StatusCode::OK, Json(json!({ "hf_mirror": hf_mirror_saved(&st.models_root), "applied": setup::hf_mirror_on() })))
}

fn monitor_snapshot(snapshot: hw::HardwareSnapshot, devices: Vec<hw::Observation>,
    sessions: &super::component_sessions::Sessions) -> anyhow::Result<Value> {
    use crate::components::capabilities::targets::target_id;
    use crate::engines::profiles::ProfileSelection;
    let locate = |target: &str| devices.iter().position(|row| row.keys.iter().any(|key| match key {
        hw::DeviceKey::Cpu => target_id("cpu", ()) == target,
        hw::DeviceKey::Cuda(id) => target_id("cuda", id) == target,
        hw::DeviceKey::Vulkan(id) => target_id("vulkan", id) == target,
        hw::DeviceKey::MetalAndCpu => false,
    }));
    let mut assignments = Vec::new();
    for route in sessions.requested_devices()?.keys() {
        let status = sessions.device_status(route)?;
        let selection = ProfileSelection {
            route_id: route.clone(), session: Default::default(), request: Default::default(),
            resource: None, target_id: None,
        };
        let mut row = match selection.checked(None) {
            Ok(spec) => json!({"route":route, "model":spec["model"], "task":spec["task"]}),
            Err(_) if matches!(route.as_str(), "voice-gate" | "wake-word") => json!({"task":route}),
            Err(_) => json!({"task":"unknown"}),
        };
        if let Some(plan) = status.planned {
            row["planned"] = json!(locate(&plan.candidate.target_id));
        }
        if status.pending {
            row["pending"] = json!(locate(&status.requested.request.requested_target_id));
            row["automatic"] = json!(status.requested.request.automatic);
        }
        if let [run] = status.running.as_slice() {
            row["running"] = json!(locate(&run.candidate.target_id));
        } else if !status.running.is_empty() {
            row["running"] = Value::Null;
        }
        assignments.push(row);
    }
    let mut wire = serde_json::to_value(&snapshot)?;
    let name = snapshot.gpu_name.to_ascii_lowercase();
    if name.contains("gpu-") || name.contains("uuid") || name.contains("pci")
        || name.contains([':', '/', '\\']) || name.split(|ch: char| !ch.is_ascii_hexdigit()).any(|part| part.len() >= 12) {
        wire["gpuName"] = json!("GPU");
    }
    wire["devices"] = json!(devices);
    wire["assignments"] = json!(assignments);
    Ok(wire)
}

pub(super) async fn hw_snapshot(State(st): State<AppState>) -> Result<Json<Value>, StatusCode> {
    tokio::task::spawn_blocking(move || {
        let snapshot = hw::snapshot();
        let inventory = hw::local_inventory();
        // Cached inventory describes topology, not current free memory.
        let cuda = match inventory.cuda {
            hw::Availability::Unsupported => None,
            _ => match hw::cards::inventory() {
                Ok(scan) => Some(scan),
                Err(hw::cards::Error::NoDevice | hw::cards::Error::NoDriver) => None,
                Err(error) => {
                    tracing::debug!("GPU metrics unavailable: {error:?}");
                    None
                }
            },
        };
        let devices = hw::observations(&snapshot, &inventory, cuda.as_ref());
        monitor_snapshot(snapshot, devices, &crate::model_storage::sessions(&st.repo_root))
    }).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map(Json).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

#[cfg(test)]
mod device_status_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capabilities_keeps_cloud_selection_and_adds_local_inventory() {
        // A rescan in any other test replaces the process-wide inventory Arc
        // and correctly invalidates an in-flight capabilities snapshot.
        const ISOLATED: &str = "SPEECH_TEST_ISOLATED_CAPABILITIES";
        if std::env::var_os(ISOLATED).is_none() {
            let module = module_path!().split_once("::").unwrap().1;
            let name = format!("{module}::capabilities_keeps_cloud_selection_and_adds_local_inventory");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name])
                .env(ISOLATED, "1")
                .output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"),
                "{name}: {}\n{stdout}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        state.models_root = root.path().join("isolated");
        std::fs::create_dir_all(&state.models_root).unwrap();
        std::fs::write(state.models_root.join("active.json"), json!({
            "tts_provider":"google", "google_tts_model":"private-choice", "asr_engine":"parakeet",
            "asr":"ultra-int8", "tts_backend":"cpu", "asr_backend":"cpu"
        }).to_string()).unwrap();
        use tower::ServiceExt;
        let repo = state.repo_root.clone();
        // Keep one-time catalogue and hardware discovery outside the snapshot deadline.
        tokio::task::spawn_blocking(move || {
            crate::model_storage::sessions(&repo).catalogue();
            hw::local_inventory();
        }).await.unwrap();
        let request = axum::http::Request::get("/engine/capabilities")
            .header("host", "127.0.0.1:8797").body(axum::body::Body::empty()).unwrap();
        let response = crate::build_router(state).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let response: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["models"]["tts"], "private-choice");
        assert_eq!(response["tts_provider"], "google");
        assert_eq!(response["selection"]["asr"], "ultra-int8");
        assert_eq!(response["modes"], json!(["speech","listening"]));
        let caps = &response["engine_capabilities"];
        assert_eq!(caps["schema"], 1);
        assert!(caps["reason"].is_null(), "snapshot failed: {}", caps["reason"]);
        assert!(!caps.to_string().contains("private-choice"));
        let routes = caps["routes"].as_array().unwrap();
        let ids: std::collections::HashSet<_> = routes.iter().map(|r| r["route_id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), routes.len());
        for row in routes {
            if !row["targets"].is_array() {
                // Unverified profile candidates publish no device targets and stay unselectable.
                assert_eq!(row["selectable"], false, "{} ({} {} {})", row["route_id"], row["engine"], row["family"], row["task"]);
                assert!(row["selection_reason"].is_string(), "{}", row["route_id"]);
                continue;
            }
            assert_eq!(row.get("runningTargetId"), Some(&Value::Null));
            let refused = row["requestedTargetId"].is_string() && row["plannedTargetId"].is_null()
                && row["targets"].as_array().unwrap().iter().any(|target|
                    target["targetId"] == row["requestedTargetId"] && target["kind"] != "auto");
            if (row["engine"] == "audio.cpp" && row["targetReason"].is_string())
                || (matches!(row["engine"].as_str(), Some("audio.cpp" | "tinyasr")) && refused) {
                assert_eq!(row.get("pendingTargetId"), row.get("requestedTargetId"));
                assert!(row["reason"].is_string());
                if !refused { assert_eq!(row["reason"], row["targetReason"]); }
                assert_eq!(row["restartRequired"], row["reason"] == "device_selection_unsupported", "{}", row["route_id"]);
                assert_eq!(row["usable"], false, "{}", row["route_id"]);
            } else {
                assert_eq!(row.get("pendingTargetId"), Some(&Value::Null));
                assert_eq!(row.get("restartRequired"), Some(&Value::Null));
            }
            for target in row["targets"].as_array().unwrap() {
                assert_ne!(target["state"], "ready");
                assert!(target["reason"].is_string());
                assert!(target["targetId"].as_str().unwrap().starts_with("t1-"));
                assert!(target.get("ordinal").is_none() && target.get("name").is_none());
            }
        }
        assert!(routes.iter().any(|r| r["engine"] == "audio.cpp" && r["targets"][0].is_object()));
        assert!(routes.iter().all(|r| r["selectable"] == false && r["selection_reason"].is_string()));
        assert!(!caps.to_string().contains("isolated"));
        assert!(routes.iter().any(|r| r["model"] == "parakeet-ultra" && r["selected"] == true));
        assert!(!routes.iter().any(|r| r["task"] == "tts" && r["selected"] == true));
    }
}
