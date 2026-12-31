//! Ручки движков и облака: модели и голоса OpenRouter, локальные серверы моделей, прокси, пресеты, PATCH /engine/opts,
//! выбор модели.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::AppState;
use crate::engines::{hw, models, profiles};
use super::component_sessions::{self, devices};

#[cfg(test)]
mod device_tests;

// ─── GET /fonts ─────────────────────────────────────────────────────────────


// ─── GET /presets ───────────────────────────────────────────────────────────

// ─── GET /engine/openrouter/models?kind=llm|vision|tts|asr ──────────────────
// Модели каталога OpenRouter, подходящие стадии (llm = текст -> текст; vision = картинка -> текст;
// tts = синтез речи; asr = транскрипция): id, имя, цены (строки USD за токен, как у OpenRouter), контекст,
// голоса. Каталог — из кэша (память -> диск -> сеть), ключ не нужен.
pub async fn openrouter_models(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let kind = q.get("kind").map(String::as_str).unwrap_or("llm");
    let Some(capability) = dub_llm::openrouter::Capability::parse(kind) else {
        return (StatusCode::BAD_REQUEST, format!("unknown model kind: {kind:?}")).into_response();
    };
    let models_root = st.models_root.clone();
    match tokio::task::spawn_blocking(move || crate::integrations::openrouter::catalog(&models_root)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(cached) => {
            let models: Vec<Value> = cached.catalog().models_for(capability).map(model_view).collect();
            Json(json!({ "models": models, "refreshed_at": cached.refreshed_at })).into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, t!("openrouter-catalog-failed", error = e)).into_response(),
    }
}

/// Модель каталога для окна: без служебных полей чат-клиента.
fn model_view(model: &dub_llm::openrouter::CatalogModel) -> Value {
    json!({
        "id": model.id,
        "name": model.name,
        "context_length": model.context_length,
        "pricing": model.pricing,
        "input_modalities": model.input_modalities,
        "voices": model.voices,
    })
}

// ─── GET /engine/openrouter/catalog, POST /engine/openrouter/catalog/refresh ─
// Сводка каталога: сколько моделей по стадиям и когда он обновлялся; refresh — скачать заново.
fn catalog_summary(cached: &crate::integrations::openrouter::CachedCatalog) -> Value {
    use dub_llm::openrouter::Capability;
    let catalog = cached.catalog();
    let count = |capability| catalog.models_for(capability).count();
    json!({
        "refreshed_at": cached.refreshed_at,
        "total": cached.models.len(),
        "counts": {
            "llm": count(Capability::Text),
            "vision": count(Capability::Vision),
            "tts": count(Capability::Speech),
            "asr": count(Capability::Transcription),
        },
    })
}

pub async fn openrouter_catalog(State(st): State<AppState>) -> Response {
    let models_root = st.models_root.clone();
    match tokio::task::spawn_blocking(move || crate::integrations::openrouter::catalog(&models_root)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(cached) => Json(catalog_summary(&cached)).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, t!("openrouter-catalog-failed", error = e)).into_response(),
    }
}

pub async fn openrouter_catalog_refresh(State(st): State<AppState>) -> Response {
    let models_root = st.models_root.clone();
    match tokio::task::spawn_blocking(move || crate::integrations::openrouter::refresh(&models_root)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(cached) => Json(catalog_summary(&cached)).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, t!("openrouter-catalog-failed", error = e)).into_response(),
    }
}

// ─── POST /engine/openrouter/verify {key} ───────────────────────────────────
// Проверка ключа OpenRouter (GET /key) без сохранения. Ключ из формы, НЕ логируется. Ответ:
// {ok:true, data:{label, limit, usage, …}} | {ok:false, error}.
pub async fn openrouter_verify(Json(body): Json<Value>) -> Response {
    let key = body.get("key").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if key.is_empty() {
        return (StatusCode::BAD_REQUEST, t!("openrouter-empty-key")).into_response();
    }
    let res = tokio::task::spawn_blocking(move || {
        dub_llm::openrouter::OpenRouter::new(Some(key)).and_then(|client| client.check_key()).map_err(|e| format!("{e:#}"))
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(dub_llm::openrouter::KeyCheck::Accepted(data)) => Json(json!({ "ok": true, "data": data })).into_response(),
        Ok(dub_llm::openrouter::KeyCheck::Rejected(detail)) => Json(json!({ "ok": false, "error": detail })).into_response(),
        Err(e) => Json(json!({ "ok": false, "error": e })).into_response(),
    }
}

// ─── GET /engine/server/models?url= — модели локального OpenAI-совместимого сервера ──────────────────────
// Сервер пользователя (Ollama, LM Studio, vLLM, llama-server) отвечает на GET <адрес>/v1/models списком
// {data:[{id}]}. Спрашиваем через сервер студии, чтобы окно не ходило на чужой адрес само. Без url — адрес из
// настроек. Ключ из хранилища уходит только на адрес, для которого его сохранили.
pub async fn server_models(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let url = q
        .get("url")
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| crate::engines::models::server_url(&st.models_root));
    let res = tokio::task::spawn_blocking(move || list_server_models(&url, crate::platform::credentials::local_server_key_for(&url)))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(models) => Json(json!({ "models": models })).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": "server_unreachable", "detail": e }))).into_response(),
    }
}

/// id моделей сервера по адресу `url` (с `/v1` или без).
pub(crate) fn list_server_models(url: &str, key: Option<String>) -> Result<Vec<String>, String> {
    let base = dub_llm::server_base(url);
    if base.is_empty() {
        return Err(t!("llm-server-no-address"));
    }
    let endpoint = format!("{base}/v1/models");
    let client = dub_llm::net::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|e| format!("http: {e}"))?;
    let mut request = client.get(&endpoint);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request.send().map_err(|e| t!("llm-server-no-answer", base = base.clone(), reason = dub_llm::net::why(&e)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(t!("llm-server-status", endpoint = endpoint.clone(), status = status.to_string()));
    }
    let body: Value = response.json().map_err(|e| t!("llm-server-not-json", endpoint = endpoint.clone(), error = e.to_string()))?;
    let models = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| t!("llm-server-not-model-list", endpoint = endpoint.clone()))?;
    Ok(models.iter().filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string)).collect())
}

// ─── POST /engine/proxy/test {mode?, kind?, url, password?} — проверить связность ──────────────────────────
// Отвечают ли HF (закачка моделей) и OpenRouter (облако) при таком прокси — до сохранения. mode по умолчанию
// custom (прежняя форма {url}); прямой доступ — mode=off, прокси Windows — mode=system. Ответ с любым
// HTTP-статусом считается: меряем транспорт. 15 с на каждый, оба параллельно, причины ошибок цепочкой.
pub async fn proxy_test(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let mode = match body.get("mode").and_then(Value::as_str) {
        None => dub_llm::net::ProxyMode::Custom,
        Some(mode) => match dub_llm::net::ProxyMode::parse(mode) {
            Some(mode) => mode,
            None => return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_proxy_mode", "detail": mode }))).into_response(),
        },
    };
    let kind = match body.get("kind").and_then(Value::as_str) {
        None => crate::engines::models::proxy_kind(&crate::engines::models::load_selection(&st.models_root)),
        Some(kind) => match dub_llm::net::ProxyKind::parse(kind) {
            Some(kind) => kind,
            None => return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_proxy_kind", "detail": kind }))).into_response(),
        },
    };
    let address = crate::app::secrets_api::proxy_test_address(
        &st.models_root,
        crate::platform::credentials::secrets_dir().as_deref(),
        body.get("url").and_then(Value::as_str).unwrap_or(""),
        body.get("password").and_then(Value::as_str),
    );
    let settings = dub_llm::net::ProxySettings { mode, kind, address: Some(address).filter(|a| !a.trim().is_empty()) };
    let res = tokio::task::spawn_blocking(move || dub_llm::net::test(settings).map_err(|e| format!("{e:#}")))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(v) => {
            let hf = v["huggingface"].as_bool() == Some(true);
            let or = v["openrouter"].as_bool() == Some(true);
            Json(json!({
                "ok": hf && or,
                "hf": hf,
                "openrouter": or,
                "hf_error": v["huggingface_error"],
                "openrouter_error": v["openrouter_error"],
            }))
            .into_response()
        }
        Err(e) => Json(json!({ "ok": false, "error": e })).into_response(),
    }
}

// ─── Пресеты железа: GET /engine/presets (список + детект GPU + рекомендация + текущий), POST /engine/preset {id} ──

async fn apple_inventory(st: &AppState) -> Result<Value, String> {
    use crate::engines::presets::{by_id, APPLE_LOCAL};
    let (models, media) = tokio::join!(
        super::capabilities_api::apple_models(st), super::capabilities_api::which_ffmpeg(st)
    );
    let (tts, llm) = models?;
    let selection = models::try_load_selection(&st.models_root).map_err(|e| e.to_string())?;
    let local = models::tts_provider(&st.models_root) == "local" && selection["llm_provider"] == "server";
    let state = if !local { "unavailable" }
        else if tts.is_empty() || llm.is_none() { "unconfirmed" }
        else { "ready" };
    let custom = by_id("custom").expect("custom preset");
    let current = if APPLE_LOCAL.keys.iter().all(|&(key, value)| selection[key] == value) {
        APPLE_LOCAL.id
    } else { custom.id };
    Ok(json!({
        "current": current,
        "hardware": {
            "platform":"macos-arm64", "ffmpeg_available":media, "ready_tts":tts,
            "recommended":if media && state == "ready" { APPLE_LOCAL.id } else { custom.id },
            "reason":"", "gpuName":"", "totalVramGb":0, "hasGpu":false,
            "totalRamGb":hw::snapshot().total_ram as f64 / hw::GIB
        },
        "presets":[
            {"id":APPLE_LOCAL.id, "title":(APPLE_LOCAL.title)(), "subtitle":(APPLE_LOCAL.subtitle)(),
             "availability":{"state":state, "reason":null, "tts":tts.first(), "llm":llm}},
            {"id":custom.id, "title":(custom.title)(), "subtitle":(custom.subtitle)()}
        ]
    }))
}

pub async fn presets_list(State(st): State<AppState>) -> Response {
    if super::capabilities_api::apple_silicon() {
        return match apple_inventory(&st).await {
            Ok(inventory) => Json(inventory).into_response(),
            Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error}))).into_response(),
        };
    }
    let models_root = st.models_root.clone();
    let lookup = move || {
        let rec = crate::engines::presets::recommend();
        let current = crate::engines::presets::current(&models_root, rec.recommended);
        (rec, current)
    };
    let (rec, current) = match tokio::task::spawn_blocking(lookup.clone()).await {
        Ok(found) => found,
        Err(_) => lookup(),
    };
    let list: Vec<Value> = crate::engines::presets::PRESETS
        .iter()
        .map(|p| json!({ "id": p.id, "title": (p.title)(), "subtitle": (p.subtitle)() }))
        .collect();
    let mut hardware = json!(rec);
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        arch => arch,
    };
    hardware["platform"] = format!("{}-{arch}", std::env::consts::OS).into();
    hardware["ffmpeg_available"] = super::capabilities_api::which_ffmpeg(&st).await.into();
    Json(json!({ "presets": list, "hardware": hardware, "current": current })).into_response()
}

pub async fn preset_apply(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    use crate::engines::presets;
    let result = if super::capabilities_api::apple_silicon() && id != "custom" {
        let inventory = match apple_inventory(&st).await {
            Ok(value) => value,
            Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error}))).into_response(),
        };
        if id != presets::APPLE_LOCAL.id || inventory["hardware"]["ffmpeg_available"] != true
            || inventory["presets"][0]["availability"]["state"] != "ready" {
            return (StatusCode::CONFLICT, Json(json!({"error":"preset_unavailable"}))).into_response();
        }
        presets::apply_preset(&st.models_root, &presets::APPLE_LOCAL)
    } else {
        presets::apply(&st.models_root, &id)
    };
    match result {
        Ok(applied) => Json(json!({
            "ok": true,
            "id": id,
            "applied": applied.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

// GET /engine/openrouter/voices?model=<id> — голоса TTS-модели с полом/возрастом/русским из встроенного
// справочника (voice_db, собран роем). Для дропдауна выбора голоса + автокастинга. Нет в справочнике ->
// пустой список (юзер введёт голос вручную).
pub async fn openrouter_voices(Query(q): Query<HashMap<String, String>>) -> Response {
    let model = q.get("model").cloned().unwrap_or_default();
    let voices = crate::integrations::cloud_voices::list(&model).cloned().unwrap_or_default();
    let ru = crate::integrations::cloud_voices::model_supports_russian(&model);
    Json(json!({ "voices": voices, "supportsRussian": ru })).into_response()
}

// ─── POST /engine/select ────────────────────────────────────────────────────
// Выбрать активный вариант модели (квант) для движка. Тело: {"id":"higgs-q6_k"} — id компонента из
// манифеста настроек. Пишем models/active.json; резолв при следующей генерации подхватит выбор без
// рестарта. Это ФАКТИЧЕСКИЙ свап-слот (в отличие от set_opts, который остался эхо-совместимостью).
async fn select_higgs(st: AppState, key: String, value: String) -> Response {
    use crate::engines::models;
    use std::io::ErrorKind;
    let result = tokio::task::spawn_blocking(move || {
        let _permit = crate::model_storage::writer(&st.repo_root)
            .map_err(|_| std::io::Error::from(ErrorKind::WouldBlock))?;
        let busy = || {
            tokio::runtime::Handle::current().block_on(st.jobs.list(None)).iter().any(|job| {
                matches!(job["kind"].as_str(), Some("synth" | "render" | "dub_audio" | "voice_design" | "voice_transfer"))
                    && matches!(job["status"].as_str(), Some("running" | "queued"))
            })
        };
        models::custom_higgs::select(&st.models_root, &key, &value, busy)?;
        Ok::<_, std::io::Error>(models::public_selection(&st.models_root))
    }).await;
    match result {
        Ok(Ok(selection)) => Json(selection).into_response(),
        Ok(Err(e)) if e.kind() == ErrorKind::WouldBlock =>
            (StatusCode::CONFLICT, "busy").into_response(),
        Ok(Err(e)) if e.kind() == ErrorKind::InvalidInput =>
            (StatusCode::BAD_REQUEST, t!("render-higgs-model-custom-missing", path = "higgs_model".to_string())).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("write selection: {e}")).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Higgs validation failed").into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Selection {
    Plan {
        mode: String, route_id: String, release_id: String,
        #[serde(rename = "targetId")]
        target: String,
        #[serde(default)]
        session: std::collections::BTreeMap<String, profiles::Parameter>,
        #[serde(default)]
        request: std::collections::BTreeMap<String, profiles::Parameter>,
    },
    Existing(profiles::packages::Input),
}

pub(super) fn valid_target(target: &str) -> bool {
    target.strip_prefix("t1-").is_some_and(|hex|
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

fn device_error(error: anyhow::Error) -> &'static str {
    match error.to_string().as_str() {
        "busy" | "dependency_busy" => "busy",
        "digest_changed" => "digest_changed",
        "selection_changed" | "profile_changed" => "selection_changed",
        "generation_changed" => "generation_changed",
        "device_missing" | "device_changed" => "device_missing",
        "device_selection_unsupported" => "device_selection_unsupported",
        "confirmation_expired" => "confirmation_expired",
        "insufficient_ram" => "insufficient_ram",
        "insufficient_vram" => "insufficient_vram",
        "ram_unknown" | "vram_unknown" => "memory_unknown",
        "held" => "held",
        _ => "verification_failed",
    }
}

/// Point a preview at a different card, never at a different binary. The
/// caller still verifies the signed package and resolves the hardware again.
fn resolve_card(row: &Value, target: &str) -> Result<(bool, Value), &'static str> {
    let targets = row["targets"].as_array().ok_or("target_missing")?;
    let mut ids = std::collections::BTreeSet::new();
    for card in targets {
        let id = card["targetId"].as_str().filter(|id| valid_target(id)).ok_or("target_missing")?;
        if !ids.insert(id) { return Err("target_conflict"); }
    }
    let requested = targets.iter().find(|t| t["targetId"] == target).ok_or("target_missing")?;
    let automatic = requested["kind"] == "auto";
    let ready = |card: &Value| match card["state"].as_str() {
        Some("ready") if card["reason"].is_null() => Ok(()),
        Some("missing") if card["reason"].is_null() || card["reason"] == "artifact_missing" => Ok(()),
        _ if card["reason"] == "device_selection_unsupported" => Err("device_selection_unsupported"),
        _ => Err("target_unavailable"),
    };
    ready(requested)?;
    let current = targets.iter().find(|t| t["targetId"] == row["plannedTargetId"]).ok_or("target_missing")?;
    if current["kind"] == "auto" || current["backend"] != row["planned_backend"]
        || requested["backend"] != current["backend"] { return Err("target_conflict"); }
    let physical = if automatic {
        // Returning to Auto undoes the explicit pin; do not keep a second GPU
        // just because it is the old physical target. The older wire schema
        // exposes a single addressable card without slot metadata.
        if current["backend"] == "cuda" && current["slot"].is_number() {
            let mut first = targets.iter().filter(|t| t["kind"] != "auto" && t["backend"] == "cuda" && t["slot"] == 0);
            let card = first.next().ok_or("target_missing")?;
            if first.next().is_some() { return Err("target_conflict"); }
            card
        } else { current }
    } else { requested };
    ready(physical)?;
    if physical["targetId"] != current["targetId"] &&
        (physical["backend"] != "cuda" || physical["kind"] != current["kind"]
        || !matches!(physical["build"].as_str(), Some("cuda12" | "cuda13"))
        || physical["build"] != current["build"]) {
        return Err("target_conflict");
    }
    Ok((automatic, physical.clone()))
}

async fn device_selection(st: AppState, selection: profiles::ProfileSelection, release: String,
    confirmation: Option<(uuid::Uuid, String)>) -> Result<Value, &'static str>
{
    use std::time::{Duration, Instant};
    let route = selection.route_id.clone();
    let target = selection.target_id.clone().ok_or("target_missing")?;
    #[cfg(test)]
    let _fixture = if super::capabilities_api::TEST_ROUTES.try_with(|_| ()).is_ok() {
        Some(profiles::packages::AUDIO_FIXTURE_LOCK.lock().await)
    } else { None };
    #[cfg(test)]
    let fixture = _fixture.is_some();
    let inventory = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if fixture { return hw::FIXTURE_SCOPE.sync_scope((), hw::refresh_local_inventory); }
        hw::refresh_local_inventory()
    }).await.map_err(|_| "device_unknown")?;
    let settings = models::try_load_selection(&st.models_root).map_err(|_| "selection_invalid")?;
    let sessions = crate::model_storage::sessions(&st.repo_root);
    let digest = sessions.catalogue().digest();
    let caps = super::capabilities_api::engine_capabilities(&st, settings.clone()).await;
    let resolve = move || {
        let mut routes = caps["routes"].as_array().ok_or("route_missing")?.iter()
            .filter(|row| row["route_id"] == route);
        let mut row = routes.next().ok_or("route_missing")?.clone();
        if routes.next().is_some() { return Err("ambiguous_route"); }
        if !row["revision"].is_string() || confirmation.as_ref().is_some_and(|(_, revision)| row["revision"] != *revision) {
            return Err("selection_changed");
        }
        let (automatic, physical) = resolve_card(&row, &target)?;
        let planned = physical["targetId"].as_str().ok_or("target_missing")?.to_owned();
        if ["requiredBytes", "availableBytes"].iter().any(|&key|
            !physical[key].is_null() && physical[key].as_u64().is_none())
        { return Err("invalid_size"); }
        let mut packages = row["packages"].as_array().ok_or("packages_absent")?.iter()
            .filter(|p| p["release_id"] == release && p["targetId"] == row["plannedTargetId"]);
        let mut result = packages.next().ok_or("package_incompatible")?.clone();
        if packages.next().is_some() { return Err("ambiguous_release"); }
        let unit = result["unitId"].as_str().ok_or("missing_unit")?.to_owned();
        let plan = sessions.prepare(component_sessions::Request {
            unit_id: unit.clone(), release_id: release.clone(), digest,
            variant: result["variant"].as_str().ok_or("package_incompatible")?.into(),
            action: component_sessions::Action::Select, offline: true,
        }).map_err(device_error)?;
        if result["generation"] != plan.generation() { return Err("generation_changed"); }
        let status = json!(plan.status().map_err(device_error)?);
        result["previousGeneration"] = status["previous"].clone();
        result["selectedGeneration"] = status["selected"].clone();
        result["targetId"] = json!(target);
        result["requestedTargetId"] = json!(target);
        result["plannedTargetId"] = json!(planned);
        for field in ["runningTargetId", "pendingTargetId", "previousTargetId", "confirmedTargetId"] {
            result[field] = row[field].clone();
        }
        result["requiredBytes"] = physical["requiredBytes"].clone();
        result["availableBytes"] = physical["availableBytes"].clone();
        let blocked = if result["busy"] == true || !status["pending"].is_null() {
            Some("busy")
        } else if status["verified"] != true || result["installed"] != true {
            Some("not_installed")
        } else if status["selected"] != plan.generation() {
            Some("not_selected")
        } else { None };
        if let Some(reason) = blocked {
            if confirmation.is_some() { return Err(reason); }
            result["reason"] = json!(reason);
            result["planId"] = Value::Null;
            return Ok(result);
        }
        let mut requirements = devices::Requirements::default();
        if !physical["requiredBytes"].is_null() {
            let bytes = physical["requiredBytes"].as_u64().ok_or("invalid_size")?;
            if physical["availableBytes"].as_u64().ok_or("memory_unknown")? < bytes {
                return Err(if physical["kind"] == "cpu" { "insufficient_ram" } else { "insufficient_vram" });
            }
            if physical["kind"] == "cpu" { requirements.ram = bytes; } else { requirements.vram = bytes; }
        }
        let ram = if requirements.ram > 0 {
            let snapshot = hw::snapshot();
            snapshot.total_ram.checked_sub(snapshot.used_ram)
        } else { None };
        let resources = devices::Resources::read(&inventory, &planned, ram).map_err(device_error)?;
        let preview = crate::engines::acpp::probe_lane(&route, &planned, &inventory, ||
            profiles::packages::probe_for_selection(&st.repo_root, &st.models_root, &settings, &row, &release))?;
        if let Some(mut ready) = preview {
            if row.get("deviceRevision").is_some() {
                super::capabilities_api::device_state(&mut ready, &sessions.device_status(&route).map_err(device_error)?);
                if ready["deviceRevision"] != row["deviceRevision"] { return Err("selection_changed"); }
            }
            let (_, addressed) = resolve_card(&ready, &target)?;
            if addressed["targetId"] != planned { return Err("target_conflict"); }
            row = ready;
        }
        row["plannedTargetId"] = json!(planned);
        row["requestedTargetId"] = json!(target);
        for field in ["release_id", "protocol", "abi", "generation"] {
            if !row[field].is_null() && row[field] != result[field] { return Err("generation_changed"); }
            row[field] = result[field].clone();
        }
        result["session"] = json!(selection.session);
        result["request"] = json!(selection.request);
        let profile = profiles::resolve_activation(std::slice::from_ref(&row), &selection)
            .map_err(|_| "route_unavailable")?;
        let _mutation = st.downloads.begin_mutation(None).map_err(|_| "busy")?;
        let _gate = crate::engines::acpp::try_one_at_a_time(row["planned_backend"].as_str().ok_or("backend_unavailable")?)
            .ok_or("busy")?;
        let _lock = models::selection_writes();
        let current = models::try_load_selection(&st.models_root).map_err(|_| "selection_invalid")?;
        if !models::same_selection_except_dictation_language(&current, &settings)
            || sessions.catalogue().digest() != digest || !std::sync::Arc::ptr_eq(&inventory, &hw::local_inventory())
        { return Err("selection_changed"); }
        let request = devices::Request { route_id: route.clone(), unit: plan.slot().into(), requested_target_id: target, automatic };
        let applying = confirmation.is_some();
        let token = if let Some((token, _)) = confirmation {
            let binding = profiles::packages::Binding {
                route_id: route.clone(), profile, plan_id: Some(token), inventory: Some(inventory),
            };
            profiles::packages::commit_profile(&st.models_root, &row, &plan, &binding, &st.downloads, &selection)?;
            result["selected"] = true.into();
            token
        } else {
            let candidate = devices::Candidate {
                target_id: planned, release_id: release, digest,
                abi: result["abi"].as_str().ok_or("package_incompatible")?.into(),
                expires: Instant::now() + Duration::from_secs(60), requirements,
                process_slot: row["planned_backend"].as_str().map(str::to_owned), fixed_dll: false,
            };
            let revision = match row.get("deviceRevision") {
                Some(v) => v.as_str().and_then(|s| s.parse::<u64>().ok()).ok_or("selection_changed")?,
                None => 0,
            };
            sessions.preview_device(&[row], &selection, revision, candidate, Some(request), |_| Ok(resources))
                .map_err(device_error)?.plan_id()
        };
        result["planId"] = json!(token.to_string());
        if applying {
            super::capabilities_api::device_state(&mut result, &sessions.device_status(&route).map_err(device_error)?);
        }
        Ok(result)
    };
    tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if fixture { return hw::FIXTURE_SCOPE.sync_scope((), resolve); }
        resolve()
    }).await.map_err(|_| "verification_failed")?
}

pub async fn select_model(State(st): State<AppState>, headers: axum::http::HeaderMap,
    input: Result<Json<Selection>, axum::extract::rejection::JsonRejection>) -> Response {
    use crate::engines::profiles::packages::{self, Input};
    let invalid = || (StatusCode::BAD_REQUEST, "invalid selection").into_response();
    let reply = |result: Result<Value, &'static str>| match result {
        Ok(receipt) => Json(receipt).into_response(),
        Err(reason) => (StatusCode::CONFLICT, Json(json!({"code":reason,"detail":reason}))).into_response(),
    };
    let input = match input {
        Ok(Json(Selection::Plan { mode, route_id, release_id, target, session, request })) => {
            if mode != "plan" || route_id.trim().is_empty() || release_id.trim().is_empty() || !valid_target(&target) {
                return invalid();
            }
            let selection = profiles::ProfileSelection {
                route_id, session, request, target_id: Some(target), resource: None,
            };
            return reply(device_selection(st, selection, release_id, None).await);
        }
        Ok(Json(Selection::Existing(input))) => input,
        Err(_) => return invalid(),
    };
    if !input.valid() {
        return (StatusCode::BAD_REQUEST, "invalid selection").into_response();
    }
    if let Input::Route(request) = input {
        let fields = json!(&request);
        if fields["targetId"].is_null() && fields["revision"].is_null() && fields["planId"].is_null() {
            return reply(packages::select(st, request).await);
        }
        let (Some(target), Some(token), Some(revision)) = (fields["targetId"].as_str(),
            fields["planId"].as_str().and_then(|id| uuid::Uuid::parse_str(id).ok()), fields["revision"].as_str())
            else { return invalid() };
        if !valid_target(target) { return invalid(); }
        let selection = profiles::ProfileSelection {
            route_id: fields["route_id"].as_str().unwrap().into(),
            session: request.session, request: request.request, target_id: Some(target.into()), resource: None,
        };
        return reply(device_selection(st, selection, fields["release_id"].as_str().unwrap().into(),
            Some((token, revision.into()))).await);
    }
    let body = json!(input);
    // Форма 1: {"key":"asr_engine","value":"whisper"} — прямая установка слота (движок/модель/квант ASR
    // и т.п.) из настроек, без скачивания. Ключ валидируем по белому списку.
    if let (Some(key), Some(val)) =
        (body.get("key").and_then(Value::as_str), body.get("value").and_then(Value::as_str))
    {
        if key == "mat3_openrail" {
            if let Err(error) = super::setup_api::window(&headers) {
                return super::setup_api::dl_error_response(error);
            }
        }
        if key == "gpu_index" && val != "auto" {
            return invalid();
        }
        if matches!(key, "asr" | "asr_engine" | "sep") && (val.contains(['/', '\\', '='])
            || val.starts_with("GPU-") || uuid::Uuid::parse_str(val).is_ok()) {
            return invalid();
        }
        if val.trim().is_empty() {
            return (StatusCode::BAD_REQUEST, "empty value").into_response();
        }
        if matches!(key, "higgs_model" | "tts") {
            return select_higgs(st, key.to_owned(), val.to_owned()).await;
        }
        if !crate::engines::models::is_selection_value(key, val) {
            return invalid();
        }
        if let Err(e) = crate::engines::models::set_selection(&st.models_root, key, val) {
            if key == "mat3_openrail" {
                return super::setup_api::internal_error("Cannot save OpenRAIL selection".into());
            }
            return (StatusCode::INTERNAL_SERVER_ERROR, format!("write selection: {e}")).into_response();
        }
        return Json(crate::engines::models::public_selection(&st.models_root)).into_response();
    }
    // Форма 2: {"id":"crisperwhisper-turbo"} — id компонента манифеста -> набор слотов (активация при скачивании
    // и переключение варианта). Пустой набор -> неизвестный компонент.
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let pairs = crate::setup::component_selection(id);
    if pairs.is_empty() {
        return (StatusCode::BAD_REQUEST, "unknown model component").into_response();
    }
    for (engine, variant) in pairs {
        if engine == "tts" {
            return select_higgs(st, engine.to_owned(), variant).await;
        }
        if let Err(e) = crate::engines::models::set_selection(&st.models_root, engine, &variant) {
            return (StatusCode::INTERNAL_SERVER_ERROR, format!("write selection: {e}")).into_response();
        }
    }
    Json(crate::engines::models::public_selection(&st.models_root)).into_response()
}

// ─── PUT /projects/{pid} ────────────────────────────────────────────────────
// Полная замена Project (undo/redo снапшот). Порт app.py.put_project: валидировать тело как Project,
// сохранить атомарно, вернуть Project.

// ─── GET /projects/{pid}/waveform?n=600 ─────────────────────────────────────
// Даунсэмпл-пики аудио (ffmpeg s16le 8kHz), кэш waveform.json. CPU, вне GPU-воркера. Порт app.py.

// ─── POST /projects/{pid}/remix?instruction= ────────────────────────────────
// Творческий ремикс: Gemma переписывает ВЕСЬ транскрипт по теме/инструкции, помечает всё dirty.
// Порт app.py.remix_project (использует translate.rewrite = flat_rewrite dub-translate).


// ─── GET /projects/{pid}/preview?t=&rev= ────────────────────────────────────
// ОДИН превью-кадр (PNG) через GPU-воркер (сериализовано). Порт app.py.preview (таймаут 300с).

// ─── GET /projects/{pid}/original?t= ────────────────────────────────────────
// Сырой кадр ОРИГИНАЛА (PNG) на t — для before/after. Порт app.py.original (source_frame, таймаут 60с).
// ВНИМАНИЕ: возвращает ОДИН PNG-кадр (как источник истины app.py), а не всё видео — фронт (ComparePane)
// использует это как <img src>.


#[cfg(test)]
mod provider_endpoint_tests {
    use super::*;
    use dub_llm::test_http::{serve, Reply};

    #[test]
    fn the_saved_server_key_goes_only_to_its_own_address() {
        let saved = serve(vec![Reply::json(200, r#"{"data":[{"id":"m"}]}"#)]);
        let foreign = serve(vec![Reply::json(200, r#"{"data":[{"id":"m"}]}"#)]);
        let dir = std::env::temp_dir().join(format!("speech-server-key-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        crate::platform::credentials::store_local_server_key_in(&dir, &format!("{}/v1", saved.base()), Some("lm-secret")).unwrap();
        let key_for = |url: &str| crate::platform::credentials::local_server_key_in(&dir, url);

        list_server_models(&foreign.base(), key_for(&foreign.base())).unwrap();
        let sent = foreign.request(0).to_ascii_lowercase();
        assert!(!sent.contains("authorization:") && !sent.contains("lm-secret"), "{sent}");

        list_server_models(&saved.base(), key_for(&saved.base())).unwrap();
        assert!(saved.request(0).to_ascii_lowercase().contains("authorization: bearer lm-secret"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_local_server_lists_its_models_in_any_address_form() {
        let server = serve(vec![
            Reply::json(200, r#"{"object":"list","data":[{"id":"gemma3:12b"},{"id":"qwen2.5vl:7b"}]}"#),
            Reply::json(200, r#"{"data":[]}"#),
            Reply::json(200, r#"{"models":[]}"#),
            Reply::json(401, r#"{"error":"no key"}"#),
        ]);
        assert_eq!(list_server_models(&format!("{}/v1/", server.base()), Some("k".into())).unwrap(), ["gemma3:12b", "qwen2.5vl:7b"]);
        let first = server.request(0);
        assert!(first.starts_with("GET /v1/models "), "{first}");
        assert!(first.to_ascii_lowercase().contains("authorization: bearer k"));
        assert!(list_server_models(&server.base(), None).unwrap().is_empty());
        assert!(!server.request(1).to_ascii_lowercase().contains("authorization:"));
        assert!(list_server_models(&server.base(), None).unwrap_err().contains("data"));
        assert!(list_server_models(&server.base(), None).unwrap_err().contains("401"));
        assert!(list_server_models("  ", None).is_err());
    }
}
