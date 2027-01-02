use super::files::open_folder;
use super::downloads::packages;
use crate::{app, model_storage, setup, AppState};
use crate::integrations::ytdlp;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::Json;
use serde_json::json;
use serde_json::Value;
use std::path::Path;
use crate::speech::dictionary_download::{self, Consent};

mod yo_backup_status;
mod retired;

#[derive(Clone)]
struct DictionaryProjection;

tokio::task_local! { static AUTHOR: (); }

impl AppState {
    /// Only the verified main editor may dispatch through the embedded router.
    pub async fn author_dictionary(action: Option<Value>) -> Result<Value, String> {
        use tower::ServiceExt;

        let router = super::PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let port = super::service::bound_port().ok_or("acting_unavailable")?;
        if let Some(body) = &action {
            if body.get("action").is_some() && body["action"] != "cancel" {
                return Err("invalid_request".into());
            }
        }
        let request = Self::author_dictionary_request(port, action);
        let response = router.clone().oneshot(request).await.expect("infallible router");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
            .await.map_err(|_| "acting_response")?;
        let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| "acting_response")?;
        if !status.is_success() {
            return Err(value["code"].as_str().or_else(|| value["error"].as_str())
                .ok_or("acting_response")?.to_owned());
        }
        let fields = value.as_object_mut().ok_or("acting_response")?;
        fields.retain(|key, _| matches!(key.as_str(), "ipaDictionaries" | "queue" | "active" | "download"));
        for job in value.pointer_mut("/queue/items").and_then(Value::as_array_mut).into_iter().flatten() {
            job["error"] = Value::Null;
        }
        for key in ["active", "download"] {
            if value[key].is_object() {
                value[key]["error"] = Value::Null;
            }
        }
        Ok(value)
    }

    /// Native IPC must verify the main webview before constructing this request.
    pub fn author_dictionary_request(port: u16, action: Option<Value>) -> axum::extract::Request {
        let path = match &action {
            None => "/setup/status",
            Some(body) if body.get("action").is_some() => "/setup/cancel",
            Some(_) => "/setup/ipa-dictionaries/confirm",
        };
        let mut request = super::acting_settings::author_request(port, action);
        request.extensions_mut().insert(DictionaryProjection);
        if path != "/setup/status" { *request.method_mut() = axum::http::Method::POST; }
        *request.uri_mut() = axum::http::Uri::from_static(path);
        request
    }
}

pub(super) async fn dictionary_projection(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if request.extensions().get::<DictionaryProjection>().is_none() {
        return next.run(request).await;
    }
    AUTHOR.scope((), super::acting_settings::author_only(request, next)).await
}

pub(super) async fn confirm_dictionary(
    State(st): State<AppState>,
    body: Result<Json<Consent>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(consent)) = body else {
        return dl_error_response(setup::DlError::new("invalid_request", "invalid_dictionary_consent"));
    };
    match tokio::task::spawn_blocking(move || st.downloads.confirm_dictionary(consent)).await {
        Ok(Ok(job)) => Json(json!({"download":job})).into_response(),
        Ok(Err(e)) => dl_error_response(e),
        Err(e) => join_failure(e),
    }
}

#[cfg(test)]
mod tests;

/// Ответ на отказ закачки/удаления: HTTP-статус по коду + {code, detail}.
pub(super) fn dl_error_response(e: setup::DlError) -> Response {
    let status = match e.code {
        "digest_changed" | "package_incompatible" | "generation_changed" | "selection_changed"
        | "held" | "not_installed" | "rollback_unavailable" | "dependency_busy"
        | "offline_missing" | "offline_import_failed" | "blocked_external_asset" => StatusCode::CONFLICT,
        "window_required" => StatusCode::FORBIDDEN,
        "busy" | "requirement_blocked" | "requirement_changed" | "selection_invalid" => StatusCode::CONFLICT,
        "invalid_installation" | "unknown_requirement" | "invalid_request" => StatusCode::BAD_REQUEST,
        "disk_space" => StatusCode::INSUFFICIENT_STORAGE,
        "nothing_to_download" | "unknown_component" | "not_removable" | "no_ids" => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "code": e.code, "detail": e.detail }))).into_response()
}

pub(super) fn join_failure(e: tokio::task::JoinError) -> Response {
    internal_error(e.to_string())
}

pub(super) fn body_ids(body: &Value) -> Vec<String> {
    body.get("ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default()
}

/// Полный статус «Первого запуска» с фоновой закачкой (ФС-обход и первая проба драйвера — в блокирующем пуле).
/// Ошибка — текст для ответа 500 (internal_error).
pub(super) async fn full_setup_status(root: std::path::PathBuf, downloads: &super::Downloads) -> Result<Value, String> {
    read_status(root, downloads, true).await
}

async fn read_status(root: std::path::PathBuf, downloads: &super::Downloads, detailed: bool) -> Result<Value, String> {
    let catalog = downloads.catalog;
    let author = AUTHOR.try_with(|_| ()).is_ok();
    let detail_root = (author || detailed).then(|| root.clone());
    let (mut status, packages, listing, sources) = tokio::task::spawn_blocking(move || {
        let manifest = catalog();
        let sources: std::collections::HashMap<_,_> = manifest.iter().filter_map(|c| {
            let file = c.files.iter().max_by_key(|f| f.size)?;
            packages::repository(file.url).map(|url| (c.id, url))
        }).collect();
        (app::engine_setup::status_for(&root, &app::models_root(&root), &manifest, detailed),
            packages::rows(&root), crate::components::listing(), sources)
    })
        .await
        .map_err(|e| e.to_string())?;
    let snapshot = downloads.snapshot().map_err(|e| e.detail)?;
    status.active = snapshot.active;
    status.queue = snapshot.queue;
    if !author {
        status.active = status.active.filter(|job| !job.dictionary());
        status.queue.items.retain(|job| !job.dictionary());
    }
    let mut value = serde_json::to_value(status).map_err(|e| e.to_string())?;
    // Verify files after the queue snapshot so terminal attempts never use a pre-install check.
    if let Some(root) = detail_root {
        let (key, details) = tokio::task::spawn_blocking(move || {
            let models = app::models_root(&root);
            if author {
                ("ipaDictionaries", dictionary_download::status(&root, &models, catalog))
            } else {
                ("yoBackups", yo_backup_status::status(&root, &models))
            }
        }).await.map_err(|e| e.to_string())?;
        value[key] = details;
    }
    value["listing"] = listing;
    for row in value["components"].as_array_mut().into_iter().flatten() {
        if let Some(source) = row["id"].as_str().and_then(|id| sources.get(id)) {
            row["source"] = json!(source);
        }
    }
    value["inventory"] = speech_setup::engine_inventory::details();
    value["packages"] = Value::Array(packages.map_err(|e| e.to_string())?);
    Ok(value)
}

pub(super) fn internal_error(detail: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "code": "internal", "detail": detail })),
    )
        .into_response()
}

/// GET /setup/status — статус каждого компонента (installed/missing/размер/место), папка моделей и свободное
/// место, видеокарта против CUDA 13 и фоновая закачка (active). Читает только диск — безопасно до закачки.
pub(super) async fn setup_status(State(st): State<AppState>, uri: axum::http::Uri, headers: axum::http::HeaderMap) -> Response {
    // The startup gate reads only readiness. Do not plan every optional package
    // or enumerate per-engine device targets before displaying a project.
    if uri.query() == Some("startup=2") {
        let root = st.repo_root.clone();
        let catalog = st.downloads.catalog;
        return match tokio::task::spawn_blocking(move || {
            let models = app::models_root(&root);
            let manifest=catalog();
            let status = app::engine_setup::status_for(&root, &models, &manifest, false);
            let changed: Vec<_> = status.components.iter().filter(|c| !c.installed &&
                c.delivery == setup::Delivery::Download && manifest.iter().find(|m| m.id == c.id)
                    .is_some_and(|m| setup::has_earlier_version_at(&root,&models,m)))
                .map(|c| &c.id).collect();
            let packages = crate::model_storage::sessions(&root).catalogue();
            let units: Vec<_> = packages.units().unwrap_or_default().iter().map(|u| &u.unit_id).collect();
            json!({"ready":status.ready,"components":status.components, "units":units,
                "changed":changed,"revision":crate::components::state(&root).revision,
                "retired": retired::list(&models), "updating":!status.updates.is_empty()})
        }).await {
            Ok(plan) => Json(plan).into_response(),
            Err(error) => internal_error(error.to_string()),
        };
    }
    if uri.query() == Some("startup=1") {
        let root = st.repo_root.clone();
        let catalog = st.downloads.catalog;
        return match tokio::task::spawn_blocking(move || {
            app::engine_setup::status_for(&root, &app::models_root(&root), &catalog(), false).ready
        }).await {
            Ok(ready) => Json(json!({ "ready": ready })).into_response(),
            Err(error) => internal_error(error.to_string()),
        };
    }
    let participant = subscriber(&headers).unwrap_or_default();
    // Progress doesn't require re-reading every model, package and GPU while
    // the installer is replacing files. Keep the same dictionary boundary.
    if uri.query() == Some("progress=1") {
        let mut snapshot = match st.downloads.snapshot() {
            Ok(snapshot) => snapshot,
            Err(e) => return internal_error(e.detail),
        };
        snapshot.active = snapshot.active.filter(|job| !job.dictionary());
        snapshot.queue.items.retain(|job| !job.dictionary());
        let mut value = json!({ "active": snapshot.active, "queue": snapshot.queue });
        st.downloads.decorate_subscriptions(&mut value, participant);
        return Json(value).into_response();
    }
    match read_status(st.repo_root.clone(), &st.downloads, uri.query() != Some("summary=1")).await {
        Ok(mut v) => {
            st.downloads.decorate_subscriptions(&mut v, participant);
            let selection = crate::engines::models::public_selection(&st.models_root);
            v["engine_capabilities"] = super::capabilities_api::engine_capabilities(&st, selection).await;
            if uri.query() != Some("summary=1") && v["engine_capabilities"]["routes"].as_array()
                .is_some_and(|routes| !routes.iter().any(|row| row["task"] == "duplex"))
            {
                v["duplex_candidate"] = super::duplex_api::candidate(st.clone()).await;
            }
            Json(v).into_response()
        }
        Err(e) => internal_error(e),
    }
}

pub(super) enum DownloadRequest {
    Package(packages::Target),
    Components(Vec<String>),
    Retire(Vec<String>),
    Mode(String),
    Control { id: String, attempt: u64, action: String },
}

impl<'de> serde::Deserialize<'de> for DownloadRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Target;
        impl<'de> serde::de::Visitor<'de> for Target {
            type Value = DownloadRequest;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("one download target")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut target = None;
                let mut id = None;
                let mut attempt = None;
                let mut action = None;
                let mut invalid = false;
                while let Some(field) = map.next_key::<String>()? {
                    invalid |= target.is_some();
                    match field.as_str() {
                        "retire" => target = Some(DownloadRequest::Retire(map.next_value()?)),
                        "package" => target = Some(DownloadRequest::Package(map.next_value()?)),
                        "ids" => target = Some(DownloadRequest::Components(map.next_value()?)),
                        "requirement" => target = Some(DownloadRequest::Mode(map.next_value()?)),
                        "id" if id.is_none() => id = Some(map.next_value()?),
                        "attempt" if attempt.is_none() => attempt = Some(map.next_value()?),
                        "action" if action.is_none() => action = Some(map.next_value()?),
                        _ => {
                            invalid = true;
                            map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                if id.is_some() || attempt.is_some() || action.is_some() {
                    return match (target, id, attempt, action) {
                        (None, Some(id), Some(attempt), Some(action)) if !invalid =>
                            Ok(DownloadRequest::Control { id, attempt, action }),
                        _ => Err(serde::de::Error::custom("invalid download control")),
                    };
                }
                // Empty IDs still produce the router's no_ids response, never a download.
                match target {
                    Some(DownloadRequest::Components(ids)) if ids.is_empty() => Ok(DownloadRequest::Components(ids)),
                    Some(request) if !invalid => Ok(request),
                    _ => Err(serde::de::Error::custom("invalid download target")),
                }
            }
        }
        deserializer.deserialize_map(Target)
    }
}

pub(super) fn window(headers: &axum::http::HeaderMap) -> Result<(), setup::DlError> {
    let origins = headers.get_all("origin");
    if headers.contains_key("x-speech-agent") || !app::local_origin(headers)
        || origins.iter().count() > 1 || origins.iter().any(|v| !v.to_str().is_ok_and(|s| {
            s == "tauri://localhost" || s.parse::<axum::http::Uri>().is_ok_and(|uri|
                matches!(uri.scheme_str(), Some("http" | "https"))
                && uri.authority().is_some_and(|a| !a.as_str().contains('@')
                    && matches!(a.host(), "localhost" | "tauri.localhost" | "127.0.0.1" | "[::1]")
                    && s.ends_with(a.as_str())))
        })) {
        return Err(setup::DlError::new("window_required", "Local window required"));
    }
    Ok(())
}

/// This identifier distinguishes simultaneous subscribers; it is never an authorization token.
/// Older windows without it can keep using the legacy single-consumer path.
fn subscriber(headers: &axum::http::HeaderMap) -> Result<Option<uuid::Uuid>, setup::DlError> {
    let mut ids = headers.get_all("x-speech-window").iter();
    let Some(raw) = ids.next() else { return Ok(None) };
    let id = raw.to_str().ok().and_then(crate::speech::book_operations::full_uuid);
    match id {
        Some(id) if !id.is_nil() && ids.next().is_none() => Ok(Some(id)),
        _ => Err(setup::DlError::new("invalid_request", "invalid_window")),
    }
}

async fn package_action(st: AppState, headers: axum::http::HeaderMap, target: packages::Target,
    folder: Option<std::path::PathBuf>) -> Response {
    if let Err(e) = window(&headers) { return dl_error_response(e); }
    let dl = st.downloads.clone();
    let participant = match subscriber(&headers) { Ok(id) => id, Err(e) => return dl_error_response(e) };
    match tokio::task::spawn_blocking(move || dl.package_for(target, folder.as_deref(), participant)).await {
        Ok(Ok(Some(job))) => {
            let mut value = json!({"download":job});
            st.downloads.decorate_subscriptions(&mut value, participant);
            Json(value).into_response()
        }
        Ok(Ok(None)) => match full_setup_status(st.repo_root, &st.downloads).await {
            Ok(mut status) => {
                st.downloads.decorate_subscriptions(&mut status, participant);
                Json(json!({"status":status})).into_response()
            }
            Err(e) => internal_error(e),
        },
        Ok(Err(e)) => dl_error_response(e),
        Err(e) => join_failure(e),
    }
}

/// POST /setup/download — добавить компоненты, режим или повторную попытку в FIFO.
pub(super) async fn setup_download(
    State(st): State<AppState>, headers: axum::http::HeaderMap,
    body: Result<Json<DownloadRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return dl_error_response(setup::DlError::new("invalid_request", t!("setup-no-ids")));
    };
    let dl = st.downloads.clone();
    if let DownloadRequest::Retire(paths) = request {
        if let Err(e) = window(&headers) { return dl_error_response(e); }
        return match tokio::task::spawn_blocking(move || retired::finish(&dl, &st.repo_root, &paths)).await {
            Ok(Ok(bytes)) => Json(json!({"freedBytes":bytes})).into_response(),
            Ok(Err(e)) => dl_error_response(e),
            Err(e) => join_failure(e),
        };
    }
    if let DownloadRequest::Package(package) = request {
        return package_action(st, headers, package, None).await;
    }
    let participant = subscriber(&headers);
    let caller = participant.as_ref().ok().copied().flatten();
    let target = headers.get("x-setup-target").map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    match tokio::task::spawn_blocking(move || match request {
        DownloadRequest::Package(_) => unreachable!(),
        DownloadRequest::Components(ids) if !ids.is_empty() && ids.iter().all(|id| !id.trim().is_empty()) => dl.start(ids),
        DownloadRequest::Mode(requirement) if !requirement.trim().is_empty() => dl.start_requirement(requirement, target),
        DownloadRequest::Control { id, attempt, action } => {
            if id.trim().is_empty() || attempt == 0 || !matches!(action.as_str(), "resume" | "retry") {
                return Err(setup::DlError::new("invalid_request", "Invalid download action"));
            }
            if dl.package_job(&id)? {
                window(&headers)?;
                dl.control_for(&id, attempt, &action, participant?)
            } else { dl.control(&id, attempt, &action) }
        }
        _ => Err(setup::DlError::new("no_ids", t!("setup-no-ids"))),
    }).await {
        Ok(Ok(job)) => {
            let mut value = json!({"download":job});
            st.downloads.decorate_subscriptions(&mut value, caller);
            Json(value).into_response()
        }
        Ok(Err(e)) => dl_error_response(e),
        Err(e) => join_failure(e),
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum CancelRequest {
    Legacy {},
    Control { id: String, attempt: u64, action: String },
}

pub(super) async fn setup_cancel(State(st): State<AppState>, request: axum::extract::Request) -> Response {
    use axum::extract::FromRequest;
    let (parts, body) = request.into_parts();
    let local = window(&parts.headers).and_then(|()| subscriber(&parts.headers));
    let invalid = || dl_error_response(setup::DlError::new("invalid_request", "Invalid download control"));
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else { return invalid() };
    let request = if bytes.is_empty() {
        CancelRequest::Legacy {}
    } else {
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return invalid();
        }
        if parts.headers.contains_key(axum::http::header::CONTENT_TYPE) {
            let request = axum::http::Request::from_parts(parts, bytes.into());
            let Ok(Json(control)) = Json::<CancelRequest>::from_request(request, &()).await else { return invalid() };
            control
        } else {
            let Ok(CancelRequest::Legacy {}) = serde_json::from_slice(&bytes) else { return invalid() };
            CancelRequest::Legacy {}
        }
    };
    let dl = st.downloads;
    let author = AUTHOR.try_with(|_| ()).is_ok();
    match tokio::task::spawn_blocking(move || {
        let (id, attempt, action) = match request {
            CancelRequest::Legacy {} => {
                let Some(job) = dl.snapshot()?.active.filter(|j| j.status == app::downloads::DownloadStatus::Downloading) else {
                    return Ok(json!({"paused":false}));
                };
                let caller = if dl.package_job(&job.id)? { local? } else { None };
                dl.control_for(&job.id, job.attempt, "pause", caller)?;
                return Ok(json!({"paused":true}));
            }
            CancelRequest::Control { id, attempt, action }
                if !id.trim().is_empty() && attempt > 0 && matches!(action.as_str(), "pause" | "cancel") =>
                (id, attempt, action),
            _ => return Err(setup::DlError::new("invalid_request", "Invalid download action")),
        };
        let caller = if dl.package_job(&id)? { local? } else { None };
        let job = if author { dl.author_stop(&id, attempt, &action)? } else { dl.control_for(&id, attempt, &action, caller)? };
        let mut result = json!({"paused":job.status == app::downloads::DownloadStatus::Paused, "download":job});
        dl.decorate_subscriptions(&mut result, caller);
        if result["download"]["subscription"] == "paused" { result["paused"] = true.into(); }
        Ok(result)
    }).await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(e)) => dl_error_response(e),
        Err(e) => join_failure(e),
    }
}

/// POST /setup/remove {ids:[...]} — удалить скачанные компоненты: {removed, freedBytes, errors, status}.
pub(super) async fn setup_remove(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let ids = body_ids(&body);
    if ids.is_empty() {
        return dl_error_response(setup::DlError::new("no_ids", t!("setup-no-ids")));
    }
    let root = st.repo_root.clone();
    let dl = st.downloads.clone();
    let res = tokio::task::spawn_blocking(move || {
        let _mutation = dl.begin_mutation(Some(&ids))?;
        let mut report = app::engine_setup::remove_components(&root, &ids)?;
        dl.forget_covering(&ids);
        if ids.iter().any(|id| id == ytdlp::COMPONENT) {
            report.errors.extend(ytdlp::remove_updates(&root));
        }
        Ok::<_, setup::DlError>(report)
    })
    .await;
    let report = match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return dl_error_response(e),
        Err(e) => return join_failure(e),
    };
    let status = match full_setup_status(st.repo_root.clone(), &st.downloads).await {
        Ok(v) => v,
        Err(e) => return internal_error(e),
    };
    Json(json!({ "removed": report.removed, "freedBytes": report.freed_bytes, "errors": report.errors, "status": status })).into_response()
}

/// POST /setup/open-models — открыть папку моделей в проводнике: {path}.
pub(super) async fn setup_open_models(State(st): State<AppState>) -> Response {
    let _permit = match model_storage::writer(&st.repo_root) {
        Ok(permit) => permit,
        Err(e) => return dl_error_response(e),
    };
    let dir = st.models_root;
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| open_folder(&dir)) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "code": "open_failed", "detail": format!("{}: {e}", dir.display()) })),
        )
            .into_response();
    }
    Json(json!({ "path": dir.to_string_lossy() })).into_response()
}

fn import_folder(root: &Path, dl: &super::Downloads, folder: &Path, only: Option<&str>) -> Result<setup::ImportReport, setup::DlError> {
    let _permit = model_storage::writer(root)?;
    let ids = only.map(|id| [id.to_owned()]);
    let _mutation = dl.begin_mutation(ids.as_ref().map(|ids| ids.as_slice()))?;
    setup::try_import_from_dir(root, folder, only)
}

/// POST /setup/browse — открыть нативный диалог выбора папки и импортировать оттуда готовые веса (без
/// докачки): {picked, imported, files, errors, status}.
pub(super) async fn setup_browse(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let root = st.repo_root.clone();
    let dl = st.downloads.clone();
    let only = body.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
    let res = tokio::task::spawn_blocking(move || {
        let title = if only.is_some() {
            t!("setup-pick-model-files")
        } else {
            t!("setup-pick-models-folder")
        };
        rfd::FileDialog::new()
            .set_title(title)
            .pick_folder()
            .map(|d| import_folder(&root, &dl, &d, only.as_deref()))
            .transpose()
    })
    .await;
    let report = match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return dl_error_response(e),
        Err(e) => return join_failure(e),
    };
    let status = match full_setup_status(st.repo_root.clone(), &st.downloads).await {
        Ok(v) => v,
        Err(e) => return internal_error(e),
    };
    let picked = report.is_some();
    let report = report.unwrap_or_default();
    Json(json!({ "picked": picked, "imported": report.imported, "files": report.files, "errors": report.errors, "status": status }))
        .into_response()
}

/// POST /setup/import {path, id?} — импортировать готовые веса из заданной папки (без диалога):
/// {imported, files, errors, status}.
#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum ImportRequest {
    Package { path: String, package: packages::Target },
    Direct { path: String, id: Option<String> },
}

pub(super) async fn setup_import(State(st): State<AppState>, headers: axum::http::HeaderMap,
    body: Result<Json<ImportRequest>, axum::extract::rejection::JsonRejection>) -> Response {
    let (path, only) = match body {
        Ok(Json(ImportRequest::Package { path, package })) => {
            return package_action(st, headers, package, Some(path.into())).await;
        }
        Ok(Json(ImportRequest::Direct { path, id })) => (path, id),
        Err(_) => return dl_error_response(setup::DlError::new("invalid_request", "Invalid import")),
    };
    if path.is_empty() || !Path::new(&path).is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "bad_path", "detail": t!("setup-no-folder", path = path.clone()) })),
        )
            .into_response();
    }
    let root = st.repo_root.clone();
    let dl = st.downloads.clone();
    let report =
        match tokio::task::spawn_blocking(move || import_folder(&root, &dl, Path::new(&path), only.as_deref())).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return dl_error_response(e),
            Err(e) => return join_failure(e),
        };
    let status = match full_setup_status(st.repo_root.clone(), &st.downloads).await {
        Ok(v) => v,
        Err(e) => return internal_error(e),
    };
    Json(json!({ "imported": report.imported, "files": report.files, "errors": report.errors, "status": status })).into_response()
}

/// GET /setup/storage — where the models folder is now, free space, used bytes, and a move in progress.
pub(super) async fn setup_storage(State(st): State<AppState>) -> Response {
    model_storage::storage_status(State(st)).await
}

/// POST /setup/storage/move {target} — move the models folder (junction/symlink left behind), or {target:null}
/// to bring it back into the studio folder. Refused while a download or a studio job is running.
pub(super) async fn setup_storage_move(State(st): State<AppState>, Json(body): Json<model_storage::MoveRequest>) -> Response {
    // A queued job takes its session read permit only when the worker starts.
    // Taking the exclusive permit just to reject the move can fail that job.
    if st.jobs.list(None).await.iter().any(|job| matches!(job["status"].as_str(), Some("queued" | "running"))) {
        return (StatusCode::CONFLICT, Json(json!({
            "error":"busy", "detail":"Wait for running jobs to finish before moving models."
        }))).into_response();
    }
    let dl = st.downloads.clone();
    let _mutation = match tokio::task::spawn_blocking(move || dl.begin_mutation(None)).await {
        Ok(Ok(guard)) => guard,
        Ok(Err(e)) if e.code == "busy" => {
            let code = if model_storage::writer(&st.repo_root).is_err() { "move_in_progress" } else { "busy" };
            return (StatusCode::CONFLICT, Json(json!({"error":code, "detail":e.detail}))).into_response();
        }
        Ok(Err(e)) => return dl_error_response(e),
        Err(e) => return join_failure(e),
    };
    // storage_move takes the exclusive counterpart of the FIFO writer permit and moves it into the worker.
    model_storage::storage_move(State(st), Json(body)).await
}
