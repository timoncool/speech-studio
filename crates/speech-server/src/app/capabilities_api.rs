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
        "asr_label": models::resolve_asr_choice(&st.repo_root, &st.models_root, &models::load_selection(&st.models_root)).label(),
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
        "asr_engines": ["parakeet","nemotron","gigaam","whisper"],
        // Видимые лимиты RAM (настройки, не авто-магия): против OOM на слабой памяти. "0" = авто (дефолт).
        "llama_ubatches": ["0","512","256","128"],      // prefill-батч Gemma (меньше = меньше RAM)
        "higgs_ref_secs_opts": ["12","8","6","4"],       // длина реф-клипа клона (сек; <12 спасает 32ГБ)
    }))
}

pub(super) async fn which_ffmpeg(st: &AppState) -> bool {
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

/// GET /hw/snapshot — снимок GPU/VRAM/темп/мощность + RAM для монитора ресурсов.
pub(super) async fn hw_snapshot() -> Json<hw::HardwareSnapshot> {
    Json(tokio::task::spawn_blocking(hw::snapshot).await.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capabilities_keeps_cloud_selection_and_adds_local_inventory() {
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        state.models_root = root.path().join("isolated");
        std::fs::create_dir_all(&state.models_root).unwrap();
        std::fs::write(state.models_root.join("active.json"), json!({
            "tts_provider":"google", "google_tts_model":"private-choice", "asr_engine":"parakeet",
            "asr":"ultra-int8", "tts_backend":"cpu", "asr_backend":"cpu"
        }).to_string()).unwrap();
        use tower::ServiceExt;
        tokio::task::spawn_blocking(hw::local_inventory).await.unwrap();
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
            assert!(row["targets"].is_array());
            assert_eq!(row.get("runningTargetId"), Some(&Value::Null));
            let refused = row["requestedTargetId"].is_string() && row["plannedTargetId"].is_null()
                && row["targets"].as_array().unwrap().iter().any(|target|
                    target["targetId"] == row["requestedTargetId"] && target["kind"] != "auto");
            if row["engine"] == "audio.cpp" && (row["targetReason"].is_string() || refused) {
                assert_eq!(row.get("pendingTargetId"), row.get("requestedTargetId"));
                assert!(row["reason"].is_string());
                if !refused { assert_eq!(row["reason"], row["targetReason"]); }
                assert_eq!(row["restartRequired"], row["reason"] == "device_selection_unsupported");
                assert_eq!(row["usable"], false);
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
