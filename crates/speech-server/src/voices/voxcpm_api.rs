use super::{voxcpm_data as data, voxcpm_profile as profile, voxcpm_runs as training, voxcpm_train::Device};
use crate::{app, AppState};
use super::voxcpm_ab as ab;
use axum::{
    extract::{rejection::{JsonRejection, QueryRejection}, FromRequest, Multipart, Path, Query, Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{Read, Seek, Write};
use tokio::io::AsyncWriteExt;

#[cfg(test)]
mod tests;

pub(crate) const JSON_LIMIT: usize = 1024 * 1024;
pub(crate) const UPLOAD_LIMIT: usize = 128 * 1024 * 1024;
type Reply = Result<Response, Response>;

fn error(code: &str) -> Response {
    if let Some(revision) = code.strip_prefix("revision_conflict:").and_then(|s| s.parse::<u64>().ok()) {
        return conflict(revision);
    }
    let status = match code {
        "not_found" | "unknown_clip" | "run_not_found" | "job_not_found" | "invalid_parent" => StatusCode::NOT_FOUND,
        "request_conflict" | "attempt_conflict" | "incompatible_parent" | "snapshot_changed" => StatusCode::CONFLICT,
        "profile_unavailable" | "device_missing" | "warm_start_unsupported" => StatusCode::SERVICE_UNAVAILABLE,
        "storage_full" => StatusCode::INSUFFICIENT_STORAGE,
        "storage_io" | "adapter_list_failed" | "invalid_run" | "checksum" | "index_checksum"
        | "atomic_write" | "missing_file" | "enqueue_failed" => StatusCode::INTERNAL_SERVER_ERROR,
        "too_large" => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::BAD_REQUEST,
    };
    app::refuse(status, code, code)
}

fn training_error(code: String) -> Response {
    match code.as_str() {
        "run_not_found" | "request_conflict" | "attempt_conflict" | "job_not_found" | "invalid_parent"
        | "incompatible_parent" | "device_missing" | "warm_start_unsupported" | "adapter_list_failed"
        | "invalid_request" | "invalid_recipe" | "consent_required" | "target_over_cap" | "ref_over_cap"
        | "silence" | "storage_full" | "not_found" | "enqueue_failed" => error(&code),
        _ if code.starts_with("revision_conflict:") => error(&code),
        _ if code.starts_with("voxcpm_") => error("profile_unavailable"),
        _ => error("storage_io"),
    }
}

fn conflict(revision: u64) -> Response {
    (StatusCode::CONFLICT, Json(json!({"error":"revision_conflict","detail":"revision_conflict",
        "current_revision":revision}))).into_response()
}

fn data_error(e: data::Error) -> Response {
    match e.current_revision {
        Some(rev) => conflict(rev),
        None => error(e.code),
    }
}

async fn disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Response> + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(work).await.map_err(|_| error("storage_io"))?
}

pub(crate) async fn comparisons(State(state): State<AppState>) -> Reply {
    disk(move || {
        state.voxcpm_recovery.map_err(training_error)?;
        ab::list(&state.repo_root).map(|v| Json(v).into_response()).map_err(|code| error(&code))
    }).await
}

pub(crate) async fn comparison(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    disk(move || {
        state.voxcpm_recovery.map_err(training_error)?;
        ab::get(&state.repo_root, &id).map(|v| Json(v).into_response()).map_err(|code| error(&code))
    }).await
}

pub(crate) async fn compare(State(state): State<AppState>, input: Result<Json<ab::Request>, JsonRejection>) -> Reply {
    let value = ab::create(state, body(input)?).await.map_err(|code| error(&code))?;
    Ok(Json(value).into_response())
}

pub(crate) async fn comparison_audio(
    State(state): State<AppState>, Path((id, side)): Path<(String, String)>, request: Request,
) -> Reply {
    let wav = disk(move || {
        state.voxcpm_recovery.map_err(training_error)?;
        let bytes = ab::audio(&state.repo_root, &id, &side).map_err(|code| error(&code))?;
        wav_file(&bytes)
    }).await?;
    wav_response(wav, request).await
}

fn body<T>(input: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    input.map(|Json(value)| value).map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE { error("too_large") } else { error("invalid_request") }
    })
}

pub(crate) async fn upload(State(state): State<AppState>, request: Request) -> Reply {
    let mut form = Multipart::from_request(request, &state).await.map_err(|_| error("invalid_multipart"))?;
    let mut manifest = None;
    let mut files = std::collections::HashMap::new();
    let multipart_error = |e: axum::extract::multipart::MultipartError| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE { error("too_large") } else { error("invalid_multipart") }
    };
    while let Some(mut field) = form.next_field().await.map_err(multipart_error)? {
        let name = field.name().ok_or_else(|| error("invalid_part"))?.to_owned();
        if name == "manifest" {
            if manifest.is_some() || !matches!(field.content_type(), None | Some("application/json" | "text/plain")) {
                return Err(error("invalid_manifest"));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                if bytes.len() + chunk.len() > JSON_LIMIT { return Err(error("too_large")); }
                bytes.extend_from_slice(&chunk);
            }
            manifest = Some(serde_json::from_slice::<data::Manifest>(&bytes).map_err(|_| error("invalid_manifest"))?);
        } else {
            if files.len() >= 1024 || files.contains_key(&name)
                || !matches!(field.content_type(), Some("audio/wav" | "audio/x-wav" | "audio/wave"))
            {
                return Err(error("invalid_part"));
            }
            let file = disk(|| tempfile::tempfile().map_err(|_| error("storage_io"))).await?;
            let mut file = tokio::fs::File::from_std(file);
            while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                file.write_all(&chunk).await.map_err(|_| error("storage_io"))?;
            }
            file.flush().await.map_err(|_| error("storage_io"))?;
            files.insert(name, file.into_std().await);
        }
    }
    let manifest = manifest.ok_or_else(|| error("missing_manifest"))?;
    disk(move || {
        let mut parts = Vec::with_capacity(files.len());
        for (id, mut file) in files {
            let mut bytes = Vec::new();
            file.rewind().and_then(|_| file.read_to_end(&mut bytes)).map_err(|_| error("storage_io"))?;
            parts.push((id, bytes));
        }
        let saved = data::Store::new(&state.repo_root).import(manifest, parts).map_err(data_error)?;
        Ok(Json(saved).into_response())
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Revision {
    revision: Option<u64>,
}

pub(crate) async fn dataset(
    State(state): State<AppState>, Path(id): Path<String>, query: Result<Query<Revision>, QueryRejection>,
) -> Reply {
    let Query(query) = query.map_err(|_| error("invalid_revision"))?;
    disk(move || {
        let saved = data::Store::new(&state.repo_root).read(&id, query.revision).map_err(data_error)?;
        Ok(Json(saved).into_response())
    }).await
}

pub(crate) async fn edit(State(state): State<AppState>, Path(id): Path<String>, input: Result<Json<data::Edit>, JsonRejection>) -> Reply {
    let edit = body(input)?;
    disk(move || {
        let saved = data::Store::new(&state.repo_root).revise(&id, edit).map_err(data_error)?;
        Ok(Json(saved).into_response())
    }).await
}

pub(crate) async fn clip(
    State(state): State<AppState>, Path((id, clip)): Path<(String, String)>,
    query: Result<Query<Revision>, QueryRejection>, request: Request,
) -> Reply {
    let Query(query) = query.map_err(|_| error("invalid_revision"))?;
    let revision = query.revision.ok_or_else(|| error("revision_required"))?;
    let wav = disk(move || {
        let bytes = data::Store::new(&state.repo_root).wav(&id, revision, &clip).map_err(data_error)?;
        wav_file(&bytes)
    }).await?;
    wav_response(wav, request).await
}

fn wav_file(bytes: &[u8]) -> Result<tempfile::NamedTempFile, Response> {
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().map_err(|_| error("storage_io"))?;
    file.write_all(bytes).map_err(|_| error("storage_io"))?;
    Ok(file)
}

async fn wav_response(wav: tempfile::NamedTempFile, request: Request) -> Reply {
    let mut response = app::serve_file_range(wav.path(), request, None).await;
    if response.status().is_success() {
        response.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("audio/wav"));
    }
    Ok(response)
}

pub(crate) async fn status(State(state): State<AppState>) -> Reply {
    disk(move || {
        let datasets = data::Store::new(&state.repo_root).list().map_err(data_error)?;
        let installed = state.voxcpm.as_ref().map(|runs| runs.installed());
        let snapshot = profile::snapshot(&state.repo_root, &state.models_root, installed.map(|(_, release)| release));
        let mut devices = Vec::new();
        let mut ids = Vec::new();
        for row in &snapshot.devices {
            let (id, kind) = match row.kind {
                Device::Cpu => ("cpu".to_owned(), "cpu"),
                Device::Cuda => {
                    let Some(card) = row.card_id() else { continue };
                    (crate::components::capabilities::targets::target_id("cuda", card), "cuda")
                }
            };
            let mut device = json!({"device_id":id,"label":row.label.as_deref().unwrap_or(&id),
                "kind":kind,"available":row.reason.is_none()});
            if let Some(reason) = row.reason { device["reason"] = json!(format!("{reason:?}")); }
            if let Some(n) = row.free_bytes { device["free_bytes"] = json!(n); }
            if let Some(n) = row.total_bytes { device["total_bytes"] = json!(n); }
            if row.reason.is_none() { ids.push(id); }
            devices.push(device);
        }
        // The applied snapshot has verified generation identities and pins. Opening the
        // native process performs an independent, uncached check under file guards.
        let can_render = installed.is_some() && snapshot.can_compare && !ids.is_empty();
        let offered = installed.is_none() && state.sessions.catalogue().offers_voxr();
        let component_ids = if offered {
            vec![speech_setup::voxcpm_runner::RUNNER, speech_setup::voxcpm_runner::MODEL_ID]
        } else { snapshot.component_ids };
        let reason = if offered {
            Some("MissingRunnerComponent".to_owned())
        } else if installed.is_none() {
            Some(super::voxcpm_apply::BLOCKED.to_owned())
        } else if !can_render {
            Some(snapshot.reason.map(|r| format!("{r:?}")).unwrap_or_else(|| "render_unavailable".into()))
        } else {
            None
        };
        let profile = json!({"profile_id":installed.map_or(speech_setup::voxcpm_runner::MODEL_ID, |(id, _)| id),
            "label":"VoxCPM2 Q8_0 · voxr","ready":snapshot.ready,"reason":reason,
            "component_ids":component_ids,"device_ids":ids,"can_train":snapshot.can_train,
            "can_compare":snapshot.can_compare,"can_render":can_render,"can_warm_start":snapshot.can_warm_start,
            "loader":can_render.then_some("voxr"),"can_resume":false,"can_scale":false});
        Ok(Json(json!({"profiles":[profile],"devices":devices,"datasets":datasets})).into_response())
    }).await
}

fn view(run: training::Run, available: bool) -> Value {
    let mut value = json!({
        "run_id":run.run_id,"job_id":run.job_id,"attempt":run.attempt,"status":run.status,
        "dataset_id":run.dataset_id,"revision":run.revision,"profile_id":run.profile_id,"device_id":run.device_id,
        "adapter_ids":run.adapter_ids,"can_warm_start":available && run.can_warm_start,"can_resume":false,
        "recipe":{},"metrics":{}
    });
    for key in ["epochs","rank","alpha","lr","seed","max_patches","activation_checkpointing","warm_start_adapter_id"] {
        if let Some(item) = run.recipe.get(key) { value["recipe"][key] = item.clone(); }
    }
    for key in ["epoch","epochs","row","rows","loss_diff","loss_stop","loss_total","eval_total",
        "elapsed_ms","peak_ram_bytes","peak_vram_bytes","peak_scope"] {
        if let Some(item) = run.metrics.get(key) { value["metrics"][key] = item.clone(); }
    }
    if let Some(reason) = run.reason {
        value["reason"] = json!(if reason.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            reason.as_str()
        } else { "training_failed" });
    }
    value
}

fn warm_start_available(state: &AppState) -> bool {
    state.voxcpm.as_ref().is_some_and(|service| {
        let (_, release) = service.installed();
        profile::snapshot(&state.repo_root, &state.models_root, Some(release)).can_warm_start
    })
}

pub(crate) async fn runs(State(state): State<AppState>) -> Reply {
    disk(move || {
        state.voxcpm_recovery.clone().map_err(training_error)?;
        let list = training::list_at(&state.repo_root).map_err(training_error)?;
        let warm = list.iter().any(|run| run.can_warm_start) && warm_start_available(&state);
        let runs: Vec<_> = list.into_iter().map(|r| view(r, warm)).collect();
        Ok(Json(json!({"runs":runs})).into_response())
    }).await
}

pub(crate) async fn run(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    disk(move || {
        state.voxcpm_recovery.clone().map_err(training_error)?;
        let saved = training::read_at(&state.repo_root, &id).map_err(training_error)?;
        let warm = saved.can_warm_start && warm_start_available(&state);
        Ok(Json(view(saved, warm)).into_response())
    }).await
}

pub(crate) async fn start(State(state): State<AppState>, input: Result<Json<training::Request>, JsonRejection>) -> Reply {
    let request = body(input)?;
    request.validate().map_err(training_error)?;
    state.voxcpm_recovery.clone().map_err(training_error)?;
    let Some(service) = &state.voxcpm else {
        return disk(move || {
            if let Some(run) = training::replay_at(&state.repo_root, &request).map_err(training_error)? {
                return Ok(Json(view(run, false)).into_response());
            }
            let dataset = data::Store::new(&state.repo_root).read(&request.dataset_id, None).map_err(data_error)?;
            if !dataset.consent { return Err(error("consent_required")); }
            if dataset.summary.revision != request.revision { return Err(conflict(dataset.summary.revision)); }
            Err(error("profile_unavailable"))
        }).await;
    };
    let saved = service.create(request).await.map_err(training_error)?;
    disk(move || {
        let warm = saved.can_warm_start && warm_start_available(&state);
        Ok(Json(view(saved, warm)).into_response())
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cancel {
    request_id: String,
    attempt: u32,
}

pub(crate) async fn cancel(
    State(state): State<AppState>, Path(id): Path<String>, input: Result<Json<Cancel>, JsonRejection>,
) -> Reply {
    let cancel = body(input)?;
    if cancel.request_id.trim().is_empty() || cancel.request_id.len() > 128 { return Err(error("invalid_request")); }
    state.voxcpm_recovery.clone().map_err(training_error)?;
    let handle = tokio::runtime::Handle::current();
    disk(move || {
        let saved = training::bind_cancel(&state.repo_root, &id, cancel.attempt, &cancel.request_id)
            .map_err(training_error)?;
        let saved = match &state.voxcpm {
            Some(service) => handle.block_on(service.cancel(&id, cancel.attempt)).map_err(training_error)?,
            None if matches!(saved.status, training::Status::Queued | training::Status::Running | training::Status::Cancelling) =>
                return Err(error("job_not_found")),
            None => saved,
        };
        let warm = saved.can_warm_start && warm_start_available(&state);
        Ok(Json(view(saved, warm)).into_response())
    }).await
}

pub(crate) async fn adapters(State(state): State<AppState>) -> Reply {
    disk(move || {
        let Some(service) = state.voxcpm else {
            return Ok(Json(json!({"adapters":[],"active_loader":null,"reason":super::voxcpm_apply::BLOCKED})).into_response());
        };
        let mut versions = service.adapters().map_err(training_error)?;
        let _pass = profile::render_pass();
        for version in &mut versions {
            version.can_scale = false;
            version.can_render = false;
            if version.can_compare {
                match super::voxcpm_apply::Route::capture(&state.repo_root, &state.models_root, &version.adapter_id) {
                    Ok(_) => {
                        version.can_render = true;
                        version.reason = None;
                    }
                    Err(_) => {
                        version.can_render = false;
                        version.reason.get_or_insert("render_unavailable");
                    }
                }
            }
        }
        let loader = versions.iter().any(|v| v.can_render).then(|| {
            json!({"id":"voxr","profile_id":service.installed().0})
        });
        let mut result = json!({"adapters":versions,"active_loader":loader});
        if loader.is_none() {
            result["reason"] = json!("render_unavailable");
        }
        Ok(Json(result).into_response())
    }).await
}
