//! Маршруты Listening: запись в проект (файл, микрофон; ссылка — через загрузку по ссылке), транскрипт, распознавание
//! и монтаж по тексту задачами общей очереди, звук записи с Range, экспорт, проверка по эталонному тексту, проект
//! Speech из транскрипта и голоса из спикеров.

use std::path::Path;

use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::listening::{jobs as listen_jobs, project as lp};
use crate::listening::jobs::{range_asr, ListenPaths};
use crate::listening::project::ListenProject;
use crate::app::{joined, refuse};
use crate::{jobs, AppState};

pub fn paths(st: &AppState) -> ListenPaths {
    crate::app::listening_paths(st)
}

fn saved(r: Result<Result<Value, String>, Response>, missing: StatusCode) -> Response {
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => refuse(missing, "listen_failed", e),
        Err(r) => r,
    }
}

fn make(workspace: &Path, pid: &str, name: &str, source: &str, origin: &str) -> Result<Value, String> {
    let project = super::create_from_source(workspace, pid, name, source, origin)?;
    Ok(json!({ "pid": pid, "project": project }))
}

/// POST /listen/upload (multipart, поле file) — новый проект из файла записи; файл пишется на диск по частям.
pub async fn upload(State(st): State<AppState>, multipart: axum::extract::Multipart) -> Response {
    receive(st, multipart, None).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct QuickStart {
    engine: String,
    lang: String,
    profiles: Option<super::model_routes::Profiles>,
}

pub async fn quick_text(State(st): State<AppState>, mut multipart: axum::extract::Multipart) -> Response {
    let settings = {
        let Ok(Some(mut field)) = multipart.next_field().await else {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "Missing settings");
        };
        if field.name() != Some("settings") {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "Expected settings first");
        }
        let mut bytes = Vec::new();
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= 65536 => bytes.extend_from_slice(&chunk),
                Ok(None) => break,
                _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "Invalid settings"),
            }
        }
        match serde_json::from_slice::<QuickStart>(&bytes) {
            Ok(v) => v,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    };
    let tmp = match tempfile::tempdir() {
        Ok(tmp) => tmp,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", e.to_string()),
    };
    receive(st, multipart, Some((tmp, settings))).await
}

async fn receive(st: AppState, mut multipart: axum::extract::Multipart, quick: Option<(tempfile::TempDir, QuickStart)>) -> Response {
    let pid = crate::platform::ids::new_id();
    let workspace = quick.as_ref().map_or(st.workspace.as_path(), |(tmp, _)| tmp.path());
    let dir = crate::listening::project_dir(workspace, &pid);
    let mut got: Option<(String, String)> = None;
    if let Ok(Some(mut field)) = multipart.next_field().await {
        let original = field.file_name().unwrap_or("record.wav").to_string();
        if !lp::is_media(&original) {
            return refuse(StatusCode::BAD_REQUEST, "not_media", t!("listen-not-media", file = original));
        }
        let ext = Path::new(&original).extension().and_then(|e| e.to_str()).unwrap_or("wav").to_ascii_lowercase();
        let source = format!("source.{ext}");
        if let Err(e) = tokio::fs::create_dir_all(&dir).await {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", format!("{}: {e}", dir.display()));
        }
        let path = dir.join(&source);
        let mut out = match tokio::fs::File::create(&path).await {
            Ok(f) => f,
            Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", format!("{}: {e}", path.display())),
        };
        loop {
            match field.chunk().await {
                Ok(Some(bytes)) => {
                    if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut out, &bytes).await {
                        let _ = tokio::fs::remove_dir_all(&dir).await;
                        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", format!("{}: {e}", path.display()));
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tokio::fs::remove_dir_all(&dir).await;
                    return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string());
                }
            }
        }
        got = Some((original, source));
    }
    let Some((original, source)) = got else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file") };
    if let Some((tmp, settings)) = quick {
        let mut project = ListenProject::new("", &source, &original);
        project.settings.engine = settings.engine;
        project.settings.lang = settings.lang;
        project.settings.profiles = settings.profiles;
        if let Err(e) = project.validate() {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", e);
        }
        let mut p = paths(&st);
        p.workspace = tmp.path().to_owned();
        // The queue owns the temporary upload until completion, rejection or cancellation.
        let job: jobs::JobFn = Box::new(move |progress| {
            let _guard = tmp;
            listen_jobs::recognize(&p, &pid, project, None, &|ev| progress(ev))
        });
        return match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Analyze, None), job).await {
            Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
            Err(e) => crate::app::enqueue_error(e),
        };
    }
    let ws = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        let made = make(&ws, &pid, &super::stem(&original), &source, &original);
        if made.is_err() {
            let _ = std::fs::remove_dir_all(crate::listening::project_dir(&ws, &pid));
        }
        made
    }))
    .await);
    saved(res, StatusCode::BAD_REQUEST)
}

use super::recording::RECORDING;


pub async fn record_stop(State(st): State<AppState>) -> Response {
    super::stop_recording_response(super::stop_recording(&st.workspace).await)
}

/// Live recognition starts only with its recogniser and the speech detector on disk: what is missing is downloaded in
/// the background (the setup download, with its progress), and the request is refused with `asr_downloading` and the
/// components until it is done.
async fn live_parts(st: &AppState, engine: &str, lang: &str) -> Result<(), Response> {
    st.downloads.prepare_language(lang, engine).await.map_err(|e| refuse(StatusCode::CONFLICT, "live_failed", e))?;
    let (root, models, engine) = (st.repo_root.clone(), st.models_root.clone(), engine.to_string());
    let lang = lang.to_owned();
    let ids = joined(tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
        let vad = crate::engines::vad::missing(&models).map_err(crate::engines::vad::resolution_error)?;
        let selection = crate::engines::models::try_load_selection(&models).map_err(|e| e.to_string())?;
        let mut ids = if crate::app::recognition::tinyasr_requested(&selection, &engine) {
            // One of several language packs can match. Never enqueue them all.
            crate::app::recognition::choice_of(&root, &models, &lang, "Live", "tinyasr")?;
            Vec::new()
        } else { crate::app::recognition::missing_parts(&root, &models, &engine) };
        for id in vad {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    })
    .await)?.map_err(|error| refuse(StatusCode::CONFLICT, "live_failed", error))?;
    if ids.is_empty() {
        return Ok(());
    }
    let dl = st.downloads.clone();
    let wanted = ids.clone();
    match joined(tokio::task::spawn_blocking(move || dl.start(wanted)).await)? {
        Err(e) if e.code != "busy" => Err(refuse(StatusCode::CONFLICT, &e.code, e.detail)),
        _ => Err((StatusCode::CONFLICT, Json(json!({ "error": "asr_downloading", "detail": t!("listen-live-downloading"), "args": { "ids": ids } }))).into_response()),
    }
}

/// POST /listen/record/start {device?, live?, lang?, engine?} — запись с микрофона в новый проект; с `live` она распознаётся по
/// фразам, пока идёт (`/listen/record/live`).
pub async fn record_start(State(st): State<AppState>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if crate::app::agent::by_agent(&headers) {
        return refuse(StatusCode::FORBIDDEN, "mic_only_person", t!("mic-only-person"));
    }
    let body = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let device = body.get("device").and_then(Value::as_str).map(str::to_string).filter(|d| !d.is_empty());
    let live = body.get("live").and_then(Value::as_bool).unwrap_or(false);
    let lang = body.get("lang").and_then(Value::as_str).unwrap_or("auto").to_string();
    let engine = body.get("engine").and_then(Value::as_str).unwrap_or_default().to_string();
    if !matches!(engine.as_str(), "" | "parakeet" | "nemotron" | "gigaam" | "whisper" | "tinyasr") {
        return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("listen-live-engine", engine = engine));
    }
    if live {
        if let Err(r) = live_parts(&st, &engine, &lang).await {
            return r;
        }
    }
    match start_input(st, device, live, lang, engine).await {
        Ok(pid) => Json(json!({ "pid": pid, "live": live })).into_response(),
        Err(response) => response,
    }
}

// The caller authorizes the request; this is the single owner of recorder startup.
pub(crate) async fn start_input(
    st: AppState, device: Option<String>, live: bool, lang: String, engine: String,
) -> Result<String, Response> {
    // Keep the open and its failure cleanup together even after an HTTP disconnect.
    let pid = crate::platform::ids::new_id();
    match tokio::spawn(open_recording(st.clone(), pid.clone(), device, live, lang, engine)).await {
        Ok(r) if r.status().is_success() => Ok(pid),
        Ok(r) => Err(r),
        Err(e) => {
            release_microphone(&crate::listening::project_dir(&st.workspace, &pid).join("source.wav")).await;
            Err(refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))
        }
    }
}


async fn open_recording(st: AppState, pid: String, device: Option<String>, live: bool, lang: String, engine: String) -> Response {
    let dir = crate::listening::project_dir(&st.workspace, &pid);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", format!("{}: {e}", dir.display()));
    }
    let path = dir.join("source.wav");
    let capture = path.clone();
    match joined(tokio::task::spawn_blocking(move || crate::voices::record::start(&capture, device)).await) {
        Ok(Ok(())) => {
            if live {
                let (root, models) = (st.repo_root.clone(), st.models_root.clone());
                if let Err(e) = joined(tokio::task::spawn_blocking(move || crate::listening::live::start(&root, &models, &lang, &engine)).await).and_then(|r| r.map_err(|e| refuse(StatusCode::CONFLICT, "live_failed", e))) {
                    release_microphone(&path).await;
                    let _ = std::fs::remove_dir_all(&dir);
                    return e;
                }
            }
            *RECORDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(pid.clone());
            crate::speech::talk::guard_mic(st.workspace.clone());
            Json(json!({ "pid": pid, "live": live })).into_response()
        }
        Ok(Err(e)) => {
            release_microphone(&path).await;
            let _ = std::fs::remove_dir_all(&dir);
            refuse(StatusCode::CONFLICT, "record_failed", e)
        }
        Err(r) => {
            release_microphone(&path).await;
            let _ = std::fs::remove_dir_all(&dir);
            r
        }
    }
}

/// Releases a microphone handle left on by a failed open, without touching a recording already under way:
/// RECORDING is set only once the capture has succeeded and the project exists, so it is empty on every error path.
async fn release_microphone(path: &std::path::Path) {
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || crate::voices::record::stop_only(&path)).await;
}


/// GET /listen/watch — the folder of recordings recognised in the background: its settings, files and how far it got.
pub async fn watch_status() -> Json<Value> {
    Json(crate::listening::watch::status())
}

/// POST /listen/watch {folder, out?, formats, keep?, engine?, lang?, rules?, digits?} — go through a folder of
/// recordings in the background (and keep watching it with `keep`).
pub async fn watch_start(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let config: crate::listening::watch::WatchConfig = match serde_json::from_value(body) {
        Ok(c) => c,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    match crate::listening::watch::start(crate::app::watch_dependencies(&st), config) {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse(StatusCode::BAD_REQUEST, "bad_watch", e),
    }
}

/// POST /listen/watch/stop — stop after the recording being recognised now.
pub async fn watch_stop(State(st): State<AppState>) -> Response {
    match crate::listening::watch::stop(&st.repo_root) {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "watch_failed", e),
    }
}

/// GET /listen/record/live — what live recognition of the recording under way has heard: phrases with their times.
pub async fn record_live() -> Json<Value> {
    Json(crate::listening::live::state_with_words())
}

/// GET /listen/{pid} — проект.
pub async fn get(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    match super::storage::snapshot(&st.workspace, &pid) {
        Ok((p, _)) => match listen_jobs::dialogue_copy::check_pair(&st.workspace, &pid, &p) {
            Ok(()) => Json(json!(p)).into_response(),
            Err(error) => refuse(StatusCode::NOT_FOUND, "no_file", error),
        },
        Err(e) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Err(e) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Err(e) => refuse(StatusCode::NOT_FOUND, "no_project", e),
    }
}

/// PUT /listen/{pid} — сохранить правки транскрипта (тексты, спикеры, скрытие, пометки к вырезке, настройки).
pub async fn put(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let ws = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let has_marks = body.get("speaker_marks").is_some();
        let has_pair = body.get("dialogue_pair").is_some();
        let foreign_pid = ["project_id", "pid"].iter().any(|key| body.get(*key).is_some_and(|id| id.as_str() != Some(pid.as_str())));
        let edits: ListenProject = serde_json::from_value(body).map_err(|e| e.to_string())?;
        edits.validate_generation()?;
        let (mut project, revision) = super::storage::snapshot(&ws, &pid)?;
        if has_pair && edits.dialogue_pair != project.dialogue_pair {
            return Err("dialogue_pair is read-only".into());
        }
        if foreign_pid || edits.recognition_generation != project.recognition_generation {
            return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("listen-recognition-changed")));
        }
        if has_marks {
            project.speaker_marks = edits.speaker_marks;
            project.speaker_marks_pid = edits.speaker_marks_pid;
        }
        project.bind_marks(&pid)?;
        if !project.speaker_marks.is_empty() && (foreign_pid
            || (!edits.source.is_empty() && edits.source != project.source)
            || (!edits.origin.is_empty() && edits.origin != project.origin)
            || (edits.created != 0 && edits.created != project.created))
        {
            return Err(format!("{}: speaker_marks belong to another recording", crate::app::PROJECT_CHANGED));
        }
        project.name = edits.name;
        project.settings = edits.settings;
        project.speakers = edits.speakers;
        project.lines = edits.lines;
        project.fixes = edits.fixes;
        project.reference = edits.reference;
        super::storage::save_exact(&ws, &pid, revision, &project)?;
        Ok(json!(project))
    }))
    .await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// GET /listen/{pid}/audio — запись (или её AAC-копия для формата, который webview не играет) с Range.
pub async fn audio(State(st): State<AppState>, AxPath(pid): AxPath<String>, req: axum::http::Request<axum::body::Body>) -> Response {
    let query = match axum::extract::Query::<Vec<(String, String)>>::try_from_uri(req.uri()) {
        Ok(query) => query.0,
        Err(error) => return error.into_response(),
    };
    if query.iter().any(|(key, _)| key == "lane") {
        let lane = match query.as_slice() {
            [(_, value)] if value == "0" => 0,
            [(_, value)] if value == "1" => 1,
            _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid dialogue lane"),
        };
        let root = st.workspace.clone();
        let owner = pid.clone();
        let file = match joined(tokio::task::spawn_blocking(move || {
            listen_jobs::dialogue_copy::lane_file(&root, &owner, lane)
        }).await) {
            Ok(Ok(file)) => file,
            Ok(Err(error)) => return refuse(StatusCode::NOT_FOUND, "no_file", error),
            Err(response) => return response,
        };
        return crate::speech::http::export_file(State(st), AxPath((pid, file)), req).await;
    }
    let ws = st.workspace.clone();
    let id = pid.clone();
    match crate::app::SourceNote::prepare(req.uri(), ws.clone(), move |expected, original| {
        let (project, revision) = super::storage::snapshot(&ws, &id).map_err(|_| StatusCode::NOT_FOUND)?;
        if revision != expected {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
        if project.source.contains(['/', '\\', ':']) || !lp::is_media(&project.source) {
            return Err(StatusCode::NOT_FOUND);
        }
        let dir = super::storage::project_dir(&ws, &id);
        let source = dir.join(project.source);
        let preview = dir.join("work/play.m4a");
        let selected = if !original && preview.try_exists().map_err(|_| StatusCode::NOT_FOUND)? {
            preview
        } else {
            source.clone()
        };
        Ok((source, selected))
    }).await {
        Ok(Some(note)) => return note.serve(req, None).await,
        Err(status) => return status.into_response(),
        Ok(None) => {}
    }
    let project = match crate::listening::load(&st.workspace, &pid) {
        Ok(p) => p,
        Err(e) if e == AppState::IMPORT_PENDING => return AppState::import_error(e),
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let dir = crate::listening::project_dir(&st.workspace, &pid);
    let copy = dir.join("work").join("play.m4a");
    let path = if copy.is_file() { copy } else { dir.join(&project.source) };
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", t!("listen-no-source"));
    }
    crate::app::serve_file_range(&path, req, None).await
}

async fn enqueue_job(
    st: &AppState, pid: String, kind: jobs::JobKind,
    run: impl FnOnce(&ListenPaths, &str, &dyn Fn(Value)) -> Result<Value, String> + Send + 'static,
) -> Response {
    let p = paths(st);
    let meta = jobs::JobMeta::new(kind, Some(&pid));
    let job: jobs::JobFn = Box::new(move |progress| run(&p, &pid, &|ev| progress(ev)));
    match st.jobs.enqueue(meta, job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Transcription {
    Full {},
    Operation(super::model_routes::Operation),
    Preview(range_asr::Request),
}

/// POST /listen/{pid}/transcribe — полная расшифровка либо кандидат range_preview без записи проекта.
pub async fn transcribe(State(st): State<AppState>, AxPath(pid): AxPath<String>, body: axum::body::Bytes) -> Response {
    let request = if body.is_empty() {
        Transcription::Full {}
    } else if body.trim_ascii_start().starts_with(b"{") {
        match serde_json::from_slice(&body) {
            Ok(request) => request,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    } else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "Expected a JSON object");
    };
    match request {
        Transcription::Full {} => {
            let (project, rev) = match super::storage::snapshot(&st.workspace, &pid) {
                Ok(snapshot) => snapshot,
                Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
            };
            let source = match range_asr::Source::read(&st.workspace, &pid, &project) {
                Ok(source) => source,
                Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
            };
            if project.settings.profiles.as_ref().is_none_or(|p| p.asr.is_none()) {
                if let Err(e) = st.downloads.prepare_language(&project.settings.lang, &project.settings.engine).await {
                    return refuse(StatusCode::CONFLICT, "asr_failed", e);
                }
            }
            #[cfg(test)]
            let controlled = super::model_routes::BACKEND.try_with(|b| b.asr).ok().flatten();
            enqueue_job(&st, pid, jobs::JobKind::Analyze, move |p, pid, progress| {
                super::model_routes::verify(&p.workspace, pid, rev, project.recognition_generation, &source)?;
                #[cfg(test)]
                if let Some(asr) = controlled {
                    let (samples, rate) = crate::audio::wavio::read_mono_f32(&source.path)?;
                    let lines = asr(&samples, rate)?;
                    return listen_jobs::publish(p, pid, project, rev, &source, lines, progress);
                }
                listen_jobs::transcribe_snapshot(p, pid, project, rev, progress)
            }).await
        }
        Transcription::Operation(operation) => {
            let prepared = match operation.prepare(&paths(&st), &pid) {
                Ok(prepared) => prepared,
                Err(e) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
                Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
            };
            enqueue_job(&st, pid, jobs::JobKind::Analyze, move |p, pid, _| prepared.run(p, pid)).await
        }
        Transcription::Preview(request) => {
            let (project, revision) = match super::storage::snapshot(&st.workspace, &pid) {
                Ok(snapshot) => snapshot,
                Err(e) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
                Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
            };
            let preview = match request.prepare(&st.workspace, &pid, project, revision) {
                Ok(preview) => preview,
                Err(e) if e.starts_with(crate::app::PROJECT_CHANGED) => return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
                Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
            };
            enqueue_job(&st, pid, jobs::JobKind::Analyze, move |p, pid, progress| preview.run(p, pid, progress)).await
        }
    }
}

/// POST /listen/{pid}/cut — «Удалить отмеченное»: новая запись и новый проект без вырезанного.
pub async fn cut(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if let Err(e) = crate::listening::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    enqueue_job(&st, pid, jobs::JobKind::Remix, listen_jobs::cut).await
}

/// GET /listen/{pid}/stats — who speaks how much: talk time, share, lines, words, pace and longest stretch per speaker.
pub async fn stats(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    match crate::listening::load(&st.workspace, &pid) {
        Ok(p) => Json(p.speaker_stats()).into_response(),
        Err(e) => refuse(StatusCode::NOT_FOUND, "no_project", e),
    }
}

/// GET /listen/subtitle-rules — the broadcasters' subtitle rules the export lays subtitles out by.
pub async fn subtitle_rules() -> Json<Value> {
    Json(json!({ "rules": dub_captions::PROFILES.iter().map(|p| json!({ "name": p.name, "max_line_len": p.max_line_len, "max_lines": p.max_lines, "max_cps": p.max_cps, "min_display_ms": p.min_display_ms, "max_display_ms": p.max_display_ms })).collect::<Vec<_>>() }))
}

/// POST /listen/{pid}/export {format, speakers?, times?, rules?, digits?} — файл транскрипта в exports проекта: {file, text,
/// too_fast}; с `rules` (профиль вещателя) субтитры раскладываются на экраны по его правилам.
pub async fn export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let format = body.get("format").and_then(Value::as_str).unwrap_or("srt").to_string();
    let rules = match body.get("rules").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        Some(name) => match dub_captions::RulesProfile::by_name(name) {
            Some(p) => Some(p),
            None => return refuse(StatusCode::BAD_REQUEST, "bad_rules", t!("listen-export-rules", rules = name.to_string(), known = dub_captions::PROFILES.iter().map(|p| p.name).collect::<Vec<_>>().join(", "))),
        },
        None => None,
    };
    let o = crate::listening::export::Opts {
        speakers: body.get("speakers").and_then(Value::as_bool).unwrap_or(true),
        times: body.get("times").and_then(Value::as_bool).unwrap_or(true),
        rules,
        digits: body.get("digits").and_then(Value::as_bool).unwrap_or(false),
    };
    let ws = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let project = crate::listening::load(&ws, &pid)?;
        let text = crate::listening::export::render(&project, &format, &o)?;
        let (rows, unknown) = if o.digits { crate::listening::export::with_digits(crate::listening::export::shown_rows(&project), &project.settings.lang)? } else { (crate::listening::export::shown_rows(&project), 0) };
        let fast = o.rules.filter(|_| matches!(format.as_str(), "srt" | "vtt" | "ass")).map(|rules| crate::listening::export::by_rules(&rows, rules, &project.settings.lang).1);
        let dir = crate::listening::project_dir(&ws, &pid).join("exports");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let base: String = project.name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect::<String>().trim().to_string();
        let file = format!("{}.{format}", if base.is_empty() { "transcript" } else { &base });
        crate::platform::fs::write_atomic(&dir.join(&file), text.as_bytes())?;
        Ok(json!({ "file": file, "text": text, "too_fast": fast, "digits_unknown": o.digits.then_some(unknown) }))
    })
    .await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// POST /listen/{pid}/aligned {reference} — строки записи с текстом эталона по времени распознанных слов; окно
/// применяет их правкой проекта (её можно отменить).
pub async fn aligned(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if body.get("mode").is_some() || body.get("cues").is_some() {
        let request: listen_jobs::cue_boundaries::Request = match serde_json::from_value(body) {
            Ok(request) => request,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        let ws = st.workspace.clone();
        let result = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
            request.run(&ws, &pid)
        })).await);
        return saved(result, StatusCode::BAD_REQUEST);
    }
    let reference = body.get("reference").and_then(Value::as_str).unwrap_or_default().to_string();
    if reference.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_reference", t!("listen-align-no-text"));
    }
    match crate::listening::load(&st.workspace, &pid) {
        Ok(p) if p.lines.is_empty() => refuse(StatusCode::CONFLICT, "not_transcribed", t!("listen-transcribe-first")),
        Ok(p) => Json(json!({ "lines": listen_jobs::align_to_text(&p, &reference) })).into_response(),
        Err(e) => refuse(StatusCode::NOT_FOUND, "no_project", e),
    }
}

/// POST /listen/{pid}/check {reference} — распознанное против эталонного текста по словам.
pub async fn check(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let reference = body.get("reference").and_then(Value::as_str).unwrap_or_default();
    match crate::listening::load(&st.workspace, &pid) {
        Ok(p) => match listen_jobs::check_reference(&p, reference) {
            Ok(report) => Json(report).into_response(),
            Err(e) => refuse(StatusCode::BAD_REQUEST, "check_failed", e),
        },
        Err(e) => refuse(StatusCode::NOT_FOUND, "no_project", e),
    }
}

/// POST /listen/{pid}/to-speech — проект Speech из транскрипта: реплики с теми же спикерами на таймкодах записи.
pub async fn to_speech(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let (ws, voices_dir) = (st.workspace.clone(), st.voices_dir.clone());
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        crate::app::convert_listening_to_speech(&ws, &voices_dir, &pid).map(|pid| json!({ "pid": pid }))
    }))
    .await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// POST /listen/{pid}/voices {speaker?} — голос из спикера записи (или всех): лучший кусок его речи по границам
/// слов — в галерею голосов, с текстом и словами куска.
pub async fn voices(State(st): State<AppState>, AxPath(pid): AxPath<String>, body: Option<Json<Value>>) -> Response {
    let only = body.and_then(|Json(v)| v.get("speaker").and_then(Value::as_str).map(str::to_string));
    let (ws, voices_dir, models_root) = (st.workspace.clone(), st.voices_dir.clone(), st.models_root.clone());
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || crate::app::extract_listening_voices(&ws, &voices_dir, &models_root, &pid, only.as_deref()))).await);
    saved(res, StatusCode::BAD_REQUEST)
}

fn profile_paths(st: &AppState) -> crate::app::profiles::Paths {
    crate::app::profiles::Paths {
        workspace: st.workspace.clone(),
        profiles: crate::voices::matching::Paths { repo_root: st.repo_root.clone(), voices_dir: st.voices_dir.clone(), models_root: st.models_root.clone() },
    }
}

/// POST /listen/{pid}/speakers/match — who each speaker of the recording is like among the named speakers and the
/// library voices, by the voice print.
pub async fn speakers_match(State(st): State<AppState>, AxPath(pid): AxPath<String>, body: axum::body::Bytes) -> Response {
    if !body.is_empty() {
        #[derive(serde::Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Match { All {}, Pair(super::model_routes::Pair) }
        match serde_json::from_slice(&body) {
            Ok(Match::All {}) if body.trim_ascii_start().starts_with(b"{") => {}
            Ok(Match::Pair(pair)) if body.trim_ascii_start().starts_with(b"{") => {
                return saved(Ok(pair.compare(&paths(&st), &pid, &st.voices_dir)), StatusCode::BAD_REQUEST);
            }
            _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "Invalid speaker comparison"),
        }
    }
    #[cfg(test)]
    if let Ok(Some(compare)) = super::model_routes::BACKEND.try_with(|b| b.compare_all) {
        return saved(Ok(super::storage::load(&st.workspace, &pid).and_then(|project| compare(&project))), StatusCode::BAD_REQUEST);
    }
    let p = profile_paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || crate::app::profiles::matches(&p, &pid))).await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// POST /listen/{pid}/speakers/remember {speaker} — keep this speaker's voice print under the name it has here.
pub async fn speaker_remember(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let speaker = body.get("speaker").and_then(Value::as_str).unwrap_or_default().to_string();
    let p = profile_paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || crate::app::profiles::remember(&p, &pid, &speaker))).await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// GET /speaker-profiles — the named speakers the studio knows by voice.
pub async fn speaker_profiles(State(st): State<AppState>) -> Response {
    match crate::voices::matching::listing(&st.repo_root) {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "read_failed", e),
    }
}

/// DELETE /speaker-profiles/{name} — forget a named speaker's voice print.
pub async fn speaker_forget(State(st): State<AppState>, AxPath(name): AxPath<String>) -> Response {
    match crate::voices::matching::forget(&st.repo_root, &name) {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse(StatusCode::NOT_FOUND, "no_profile", e),
    }
}


/// POST /listen/from-path {path} — проект Listening файла этого компьютера (для агента): тот же файл с теми же
/// размером и временем находит прежний проект.
pub async fn from_path(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let path = std::path::PathBuf::from(body.get("path").and_then(Value::as_str).unwrap_or_default());
    let ws = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let (pid, existing) = super::project_of_file(&ws, &path)?;
        Ok(json!({ "pid": pid, "existing": existing }))
    }))
    .await);
    saved(res, StatusCode::BAD_REQUEST)
}

/// POST /separate {path} — голос файла отдельно от музыки и шума (Roformer) задачей; готовый — сразу путь.
pub async fn separate_file(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let path = std::path::PathBuf::from(body.get("path").and_then(Value::as_str).unwrap_or_default());
    if !path.is_file() || !lp::is_media(&path.to_string_lossy()) {
        return refuse(StatusCode::BAD_REQUEST, "not_media", t!("listen-not-media", file = path.display().to_string()));
    }
    let key = match super::file_key(&path, "separate") {
        Ok(k) => k,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    let out = st.workspace.join(".separate").join(&key);
    let vocals = out.join("vocals.flac");
    if vocals.is_file() {
        return Json(json!({ "done": true, "vocals": vocals, "instrumental": out.join("instrumental.flac") })).into_response();
    }
    let (repo_root, models_root) = (st.repo_root.clone(), st.models_root.clone());
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| crate::listening::jobs::separate_to(&repo_root, &models_root, &path, &out, &|ev| progress(ev)));
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Separate, None), job).await {
        Ok(job_id) => Json(json!({ "done": false, "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::storage;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn quick_text_rejects_bad_uploads_without_writing_to_projects() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let files = || std::fs::read_dir(&state.workspace).into_iter().flatten()
            .map(|e| e.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let before = files();
        let router = axum::Router::new().route("/listen/quick/text", axum::routing::post(quick_text))
            .with_state(state.clone());
        for (settings, file) in [(r#"{"engine":"","lang":"auto"}"#, "invalid.exe"),
            (r#"{"engine":"","lang":"auto","pid":"existing"}"#, "test.wav")] {
            let data = format!("--b\r\nContent-Disposition: form-data; name=\"settings\"\r\n\r\n{settings}\r\n--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file}\"\r\n\r\naudio\r\n--b--\r\n");
            let req = Request::post("/listen/quick/text").header("Content-Type", "multipart/form-data; boundary=b")
                .body(Body::from(data)).unwrap();
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), StatusCode::BAD_REQUEST);
            assert_eq!(files(), before);
        }
    }

    #[tokio::test]
    async fn quick_text_empty_audio_fails_in_queue_without_a_saved_recording() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let router = axum::Router::new().route("/listen/quick/text", axum::routing::post(quick_text))
            .with_state(state.clone());
        let data = concat!("--b\r\nContent-Disposition: form-data; name=\"settings\"\r\n\r\n",
            r#"{"engine":"","lang":"auto"}"#, "\r\n--b\r\n",
            "Content-Disposition: form-data; name=\"file\"; filename=\"empty.wav\"\r\n\r\n\r\n--b--\r\n");
        let req = Request::post("/listen/quick/text").header("Content-Type", "multipart/form-data; boundary=b")
            .body(Body::from(data)).unwrap();
        let reply = router.oneshot(req).await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(reply.into_body(), 4096).await.unwrap()).unwrap();
        assert!(body.get("pid").is_none());
        let job = state.jobs.wait(body["job_id"].as_str().unwrap(), 10).await.unwrap();
        assert_ne!(job["status"], "done", "{job}");
        assert!(job["pid"].is_null());
        assert_eq!(std::fs::read_dir(&state.workspace).into_iter().flatten().count(), 0);
    }

    #[tokio::test]
    async fn invalid_lane_never_returns_the_mix_or_a_client_supplied_file() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let pid = "recording1";
        let ws = &state.workspace;
        let project = ListenProject::new("test", "source.wav", "original");
        storage::save(ws, pid, &project).unwrap();
        std::fs::write(ws.join(pid).join("source.wav"), b"mix").unwrap();
        let router = axum::Router::new().route("/listen/{pid}/audio", axum::routing::get(audio))
            .with_state(state.clone());
        for (query, expected) in [
            ("lane=0", StatusCode::NOT_FOUND), ("lane=1", StatusCode::NOT_FOUND),
            ("lane=", StatusCode::BAD_REQUEST), ("lane=2", StatusCode::BAD_REQUEST),
            ("lane=0&%6cane=1", StatusCode::BAD_REQUEST), ("lane=0&source_note=1", StatusCode::BAD_REQUEST),
            ("lane=../source.wav", StatusCode::BAD_REQUEST),
        ] {
            let req = Request::get(format!("/listen/{pid}/audio?{query}")).body(Body::empty()).unwrap();
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), expected);
        }
        let mut forged = json!(project);
        forged["dialogue_pair"] = json!({"start":0.0,"end":1.0,"rate":24000,"speakers":[null,null],"tracks":[
            {"lane":0,"file":"../source.wav","frames":24000},{"lane":1,"file":"foreign.wav","frames":24000}
        ]});
        let response = put(State(state.clone()), AxPath(pid.into()), Json(forged)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(storage::snapshot(ws, pid).unwrap(), (project, 1));
    }

    #[tokio::test]
    async fn source_note_audio_requires_both_versions_even_with_a_play_copy() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let pid = "recording1";
        let project = ListenProject::new("test", "source.m4a", "original");
        storage::save(&ws, pid, &project).unwrap();
        let dir = storage::project_dir(&ws, pid);
        let source = dir.join("source.m4a");
        let wav = dir.join("input.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.2; 16000], 16000).unwrap();
        crate::audio::media::encode_preview_aac(&wav, &source).unwrap();
        let original = fs::read(&source).unwrap();
        fs::create_dir_all(dir.join("work")).unwrap();
        let preview = dir.join("work/play.m4a");
        fs::write(&preview, b"preview1").unwrap();
        let router = crate::build_router(state);
        let get = |query: &str, range: &str, tags: Option<&HeaderMap>| {
            let mut request = Request::get(format!("/listen/{pid}/audio?{query}"))
                .header("host", "127.0.0.1:8797").header("x-speech-window", "one");
            if !range.is_empty() { request = request.header("range", range); }
            if let Some(tags) = tags {
                request = request.header("if-match", &tags["etag"]).header("x-source-if-match", &tags["x-source-etag"]);
            }
            router.clone().oneshot(request.body(Body::empty()).unwrap())
        };
        let query = "source_note=1&note_rev=1";
        assert_eq!(get("source_note=1", "", None).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(get("source_note=1&note_rev=2", "", None).await.unwrap().status(), StatusCode::PRECONDITION_FAILED);
        let full = get("source_note=1&note_rev=1&note_original=1", "", None).await.unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        let digest = |path: &Path| format!("\"{}\"", crate::setup::sha256_file(path, &|| false).unwrap().unwrap());
        assert_eq!(full.headers()["etag"], digest(&source));
        assert_eq!(to_bytes(full.into_body(), usize::MAX).await.unwrap().as_ref(), original.as_slice());
        let first = get(query, "bytes=0-2", None).await.unwrap();
        assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);
        let tags = first.headers().clone();
        assert_eq!(tags["x-project-rev"], "1");
        assert_eq!(tags["etag"], digest(&preview));
        assert_eq!(tags["x-source-etag"], digest(&source));
        let check = || get(query, "bytes=0-0", Some(&tags));
        assert_eq!(check().await.unwrap().status(), StatusCode::PARTIAL_CONTENT);
        let invalid = get(query, "bytes=8-", Some(&tags)).await.unwrap();
        assert_eq!(invalid.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(invalid.headers()["content-range"], "bytes */8");
        fs::write(&preview, b"preview2").unwrap();
        assert_eq!(check().await.unwrap().status(), StatusCode::PRECONDITION_FAILED);
        fs::write(&preview, b"changed!").unwrap();
        assert_eq!(&to_bytes(first.into_body(), 3).await.unwrap()[..], b"pre");
        fs::write(&preview, b"preview1").unwrap();
        let mut changed = original.clone();
        *changed.last_mut().unwrap() ^= 1;
        let stamp = source.metadata().unwrap().modified().unwrap();
        fs::write(&source, changed).unwrap();
        fs::File::options().write(true).open(&source).unwrap().set_modified(stamp).unwrap();
        let refused = check().await.unwrap();
        assert_eq!(refused.status(), StatusCode::PRECONDITION_FAILED);
        assert!(to_bytes(refused.into_body(), 0).await.unwrap().is_empty());
        let removed = source.clone();
        let raced = crate::app::SourceNote::during_request(
            move || fs::remove_file(&removed).unwrap(), get(query, "bytes=0-0", None),
        ).await.unwrap();
        assert_eq!(raced.status(), StatusCode::NOT_FOUND);
        assert_eq!(check().await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(get(query, "", None).await.unwrap().status(), StatusCode::NOT_FOUND);
        let ordinary = get("", "", None).await.unwrap();
        assert_eq!(&to_bytes(ordinary.into_body(), 8).await.unwrap()[..], b"preview1");
        let mut foreign = json!(project);
        foreign["source"] = json!("../other.wav");
        fs::write(ws.join("other.wav"), b"foreign").unwrap();
        fs::write(dir.join("project.json"), foreign.to_string()).unwrap();
        let rev = storage::snapshot(&ws, pid).unwrap().1;
        assert_eq!(get(&format!("source_note=1&note_rev={rev}"), "", None).await.unwrap().status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn library_recording() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "recording1";
        let dir = storage::project_dir(ws, pid);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("project.json");
        let router = crate::build_router(state.clone());
        let library = || async {
            let response = crate::speech::http::list(State(state.clone()), axum::extract::Query(vec![])).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        assert_eq!(request(&router, None, StatusCode::NOT_FOUND).await.1["error"], "no_project");
        assert_eq!(library().await, json!({"projects":[]}));
        std::fs::write(&file, "{").unwrap();
        assert_eq!(request(&router, None, StatusCode::NOT_FOUND).await.1["error"], "no_project");
        let broken = library().await;
        assert_eq!(broken["projects"], json!([]));
        assert_eq!(broken["errors"][0]["pid"], pid);
        for malformed in [
            json!({"kind":"listening","made":"subs"}),
            json!({"kind":"listening","lines":[{"text":"visible","words":[{"start":"bad"}]}]}),
            json!({"kind":"listening","recognition_generation":-1}),
        ] {
            std::fs::write(&file, malformed.to_string()).unwrap();
            assert_eq!(request(&router, None, StatusCode::NOT_FOUND).await.1["error"], "no_project");
            let result = library().await;
            assert_eq!(result["projects"], json!([]));
            assert_eq!(result["errors"][0]["pid"], pid);
        }
        let empty = ListenProject::new("Empty", "source.wav", "test");
        storage::save(ws, pid, &empty).unwrap();
        for legacy in [false, true] {
            if legacy {
                std::fs::write(&file, json!({
                    "created":123,"kind":"listening","name":"Old","source":"source.wav",
                    "duration":4.5,"speakers":{"a":"Lee","b":"Jo"},"made":{"by":"subs"},
                    "lines":[{"text":"shown","words":[{"text":"shown"}]},{"text":"hide","hidden":true},{"text":" "}]
                }).to_string()).unwrap();
            }
            let full = storage::load(ws, pid).unwrap();
            let (_, opened) = request(&router, None, StatusCode::OK).await;
            assert_eq!(opened, json!(full));
            let mut expected = crate::listening::summary(&full);
            expected["pid"] = json!(pid);
            expected["kind"] = json!(lp::KIND);
            let time = file.metadata().unwrap().modified().unwrap();
            expected["mtime"] = json!(time.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
            assert_eq!(expected["lines"], usize::from(legacy));
            assert_eq!(library().await, json!({"projects":[expected]}));
        }
    }

    async fn post_aligned(router: &axum::Router, body: Value, status: StatusCode) -> Value {
        let request = Request::post("/listen/recording1/aligned")
            .header("host", "127.0.0.1:8797")
            .header("content-type", "application/json")
            .header("x-speech-window", "one")
            .body(Body::from(body.to_string())).unwrap();
        let (parts, response) = router.clone().oneshot(request).await.unwrap().into_parts();
        let bytes = to_bytes(response, usize::MAX).await.unwrap();
        assert_eq!(parts.status, status, "{body}: {bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn cue_bounds_checks_the_recording_and_keeps_marks_revision_and_reference_alignment() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let router = crate::build_router(state);
        let pid = "recording1";
        let mut project = ListenProject::new("test", "source.wav", "original");
        project.duration = 3.0;
        project.recognition_generation = 2;
        project.speakers.insert("0".into(), "Lee".into());
        project.lines = serde_json::from_value(json!([
            {"id":"l0","speaker":"0","text":"hello","start":0.5,"end":1.0,
             "words":[{"text":"hello","start":0.5,"end":1.0}]},
            {"id":"l1","speaker":"0","text":"да","start":2.0,"end":2.5,
             "words":[{"text":"да","start":2.0,"end":2.5}]}
        ])).unwrap();
        project.speaker_marks_pid = pid.into();
        project.speaker_marks = serde_json::from_value(json!([
            {"generation":2,"line_id":"l1","word_index":0,"start":2.0,"end":2.5,"kind":"uncertain"}
        ])).unwrap();
        storage::save(&ws, pid, &project).unwrap();
        let dir = storage::project_dir(&ws, pid);
        let bytes = std::fs::read(dir.join("project.json")).unwrap();
        let valid = json!({"mode":"cue_bounds","rev":1,"recognition_generation":2,"cues":[
            {"id":"opaque:7","start":0.75,"end":1.25,"text":"Hello!","actor":"Lee"},
            {"id":"opaque:2","start":2.0,"end":2.5,"text":"Да."}
        ]});
        std::fs::create_dir(dir.join("work")).unwrap();
        std::fs::write(dir.join("work/play.m4a"), b"not the source").unwrap();
        post_aligned(&router, valid.clone(), StatusCode::BAD_REQUEST).await;
        let src = dir.join("source.wav");
        let mut samples = vec![0.0; 48000];
        samples[8000..16000].fill(0.5);
        samples[32000..40000].fill(0.5);
        crate::audio::wavio::write_mono_f32(&src, &samples, 16000).unwrap();
        let original = std::fs::read(&src).unwrap();
        for (field, value) in [("rev", 0), ("recognition_generation", 1)] {
            let mut stale = valid.clone();
            stale[field] = json!(value);
            let error = post_aligned(&router, stale, StatusCode::CONFLICT).await;
            assert_eq!(error["error"], "project_changed");
        }
        for (field, value) in [
            ("source", json!("other.wav")), ("pid", json!("recording2")), ("cues", json!([])),
            ("rev", json!("1")), ("mode", json!("unknown")), ("reference", json!("hello")),
        ] {
            let mut bad = valid.clone();
            bad[field] = value;
            post_aligned(&router, bad, StatusCode::BAD_REQUEST).await;
        }
        for (field, value) in [
            ("start", Value::Null), ("end", json!("NaN")), ("start", json!("")), ("start", json!(-1)),
            ("end", json!(0.75)), ("id", json!("opaque:2")), ("text", json!(" ")), ("path", json!("other.wav")),
        ] {
            let mut bad = valid.clone();
            bad["cues"][0][field] = value;
            post_aligned(&router, bad, StatusCode::BAD_REQUEST).await;
        }
        let mut reversed = valid.clone();
        reversed["cues"].as_array_mut().unwrap().reverse();
        post_aligned(&router, reversed, StatusCode::BAD_REQUEST).await;
        let result = post_aligned(&router, valid, StatusCode::OK).await;
        assert_eq!(result["rev"], 1);
        assert_eq!(result["recognition_generation"], 2);
        let rows = &result["cues"];
        assert_eq!(rows[0]["id"], "opaque:7");
        assert_eq!(rows[0]["before"], json!([0.75, 1.25]));
        assert_eq!(rows[0]["state"], "ready", "{rows}");
        assert!(rows[0]["suggested"][0].as_f64().unwrap() < 0.5);
        assert_eq!(rows[1]["state"], "review");
        assert!(rows[1].get("suggested").is_none());
        let legacy = post_aligned(&router, json!({"reference":"Hello! Да."}), StatusCode::OK).await;
        assert_eq!(legacy["lines"][0]["text"], "Hello!");
        assert_eq!(legacy["lines"][1]["start"], 2.0);
        assert_eq!(std::fs::read(src).unwrap(), original);
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), bytes);
        assert_eq!(storage::snapshot(&ws, pid).unwrap(), (project, 1));
    }

    async fn post_transcription(router: &axum::Router, body: &str, status: StatusCode) -> Value {
        let request = Request::post("/listen/recording1/transcribe")
            .header("host", "127.0.0.1:8797")
            .header("content-type", "application/json")
            .header("x-speech-window", "one")
            .body(Body::from(body.to_owned())).unwrap();
        let (parts, response) = router.clone().oneshot(request).await.unwrap().into_parts();
        let bytes = to_bytes(response, usize::MAX).await.unwrap();
        assert_eq!(parts.status, status, "{body}: {bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn transcribe_rejects_malformed_nonempty_requests_and_stale_snapshots_before_queueing() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let jobs = state.jobs.clone();
        let router = crate::build_router(state);
        let pid = "recording1";
        let mut project = ListenProject::new("test", "source.wav", "original");
        project.duration = 1.0;
        storage::save(&ws, pid, &project).unwrap();
        let dir = storage::project_dir(&ws, pid);
        let src = dir.join("source.wav");
        crate::audio::wavio::write_mono_f32(&src, &[0.0; 16_000], 16_000).unwrap();
        let original = std::fs::read(&src).unwrap();
        let bytes = std::fs::read(dir.join("project.json")).unwrap();
        let valid = json!({"mode":"range_preview","rev":1,"recognition_generation":0,
            "start":0.0,"end":1.0,"engine":"whisper","lang":"en"});
        for body in [" ", "null", "[]", "false", "1", "{", "{}{}", r#"{"engine":"parakeet"}"#, r#"{"mode":"range_preview"}"#] {
            post_transcription(&router, body, StatusCode::BAD_REQUEST).await;
        }
        for (key, value) in [
            ("mode", json!("other")), ("engine", json!("openrouter")), ("engine", json!("fal")), ("engine", json!("")),
            ("lang", json!("")), ("lang", json!("../en")), ("source", json!("other.wav")), ("pid", json!("recording2")),
            ("start", json!(-0.01)), ("start", json!(1)), ("end", json!(1.01)), ("end", json!("NaN")),
            ("rev", json!("1")), ("rev", json!(1.5)), ("recognition_generation", json!(null)),
            ("recognition_generation", json!(-1)), ("recognition_generation", json!(9007199254740992u64)),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            post_transcription(&router, &bad.to_string(), StatusCode::BAD_REQUEST).await;
        }
        for (key, value) in [("rev", 0), ("recognition_generation", 1)] {
            let mut stale = valid.clone();
            stale[key] = json!(value);
            let error = post_transcription(&router, &stale.to_string(), StatusCode::CONFLICT).await;
            assert_eq!(error["error"], "project_changed");
        }
        assert!(jobs.list(Some(pid)).await.is_empty());

        let (release, paused) = std::sync::mpsc::channel();
        let blocker = jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Analyze, Some("other")), Box::new(move |_| {
            paused.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            Ok(Value::Null)
        })).await.unwrap();
        for body in ["", " { } ", &valid.to_string()] {
            let response = post_transcription(&router, body, StatusCode::OK).await;
            let id = response["job_id"].as_str().unwrap();
            let queued = jobs.snapshot(id).await.unwrap();
            assert_eq!(queued["kind"], "analyze");
            assert_eq!(queued["pid"], pid);
            assert_eq!(queued["status"], "queued");
            jobs.cancel(id).await.unwrap();
        }
        release.send(()).unwrap();
        assert_eq!(jobs.wait(&blocker, 10).await.unwrap()["status"], "done");
        assert_eq!(std::fs::read(src).unwrap(), original);
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), bytes);
        assert_eq!(storage::snapshot(&ws, pid).unwrap(), (project, 1));
    }

    async fn request(router: &axum::Router, put: Option<(u64, Value)>, status: StatusCode) -> (HeaderMap, Value) {
        let path = "/listen/recording1";
        let (builder, body) = match put {
            Some((revision, value)) => (Request::put(path).header("x-project-rev", revision), Body::from(value.to_string())),
            None => (Request::get(path), Body::empty()),
        };
        let request = builder.header("host", "127.0.0.1:8797")
            .header("content-type", "application/json")
            .header("x-speech-window", "one")
            .body(body).unwrap();
        let (parts, body) = router.clone().oneshot(request).await.unwrap().into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        assert_eq!(parts.status, status, "{bytes:?}");
        (parts.headers, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn legacy_edits_preserve_server_fields_and_require_exact_window_revision() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let router = crate::build_router(state);
        let pid = "recording1";
        let mut project = ListenProject::new("before", "source.wav", "original.wav");
        project.key = "file-key".into();
        project.duration = 5.0;
        project.made = Some(lp::Made { by: "subs".into(), ..Default::default() });
        storage::save(&ws, pid, &project).unwrap();
        let (headers, mut body) = request(&router, None, StatusCode::OK).await;
        assert_eq!(headers["x-project-rev"], "1");
        assert_eq!(body, json!(project));
        body.as_object_mut().unwrap().remove("recognition_generation");
        body.as_object_mut().unwrap().extend(json!({
            "kind":"speech","created":0,"version":99,"source":"../other.wav","origin":"fake",
            "duration":100,"key":"other","made":null,"name":"after","reference":"hello",
            "settings":{"lang":"en"},"speakers":{"0":"Lee"},"fixes":[{"heard":"hi","say":"hello"}],
            "lines":[{"id":"l0","text":"hello","words":[{"text":"hello","cut":true}]}]
        }).as_object().unwrap().clone());
        let (headers, saved) = request(&router, Some((1, body.clone())), StatusCode::OK).await;
        assert_eq!(headers["x-project-rev"], "2");
        let mut expected = json!(project);
        for key in ["name", "reference", "speakers", "fixes"] {
            expected[key] = body[key].clone();
        }
        expected["settings"]["lang"] = json!("en");
        expected["lines"] = json!(serde_json::from_value::<Vec<lp::Line>>(body["lines"].clone()).unwrap());
        assert_eq!(saved, expected);
        assert_eq!(json!(storage::load(&ws, pid).unwrap()), expected);
        body["name"] = json!("late");
        let (_, error) = request(&router, Some((1, body)), StatusCode::CONFLICT).await;
        assert_eq!(error["error"], "project_changed");
        let (actual, revision) = storage::snapshot(&ws, pid).unwrap();
        assert_eq!(revision, 2);
        assert_eq!(json!(actual), expected);
    }

    #[tokio::test]
    async fn fresh_revision_cannot_replace_a_recognition_or_write_invalid_generations() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let router = crate::build_router(state);
        let pid = "recording1";
        storage::save(&ws, pid, &ListenProject::new("test", "source.wav", "original")).unwrap();
        let (mut result, revision) = storage::snapshot(&ws, pid).unwrap();
        result.made = Some(lp::Made { by: "parakeet".into(), ..Default::default() });
        result.lines.push(lp::Line { id: "l0".into(), text: "recognized".into(), ..Default::default() });
        storage::commit_recognition(&ws, pid, revision, result).unwrap();
        let (headers, current) = request(&router, None, StatusCode::OK).await;
        assert_eq!(headers["x-project-rev"], "2");
        assert_eq!(current["recognition_generation"], 1);
        let path = storage::project_dir(&ws, pid).join("project.json");
        let bytes = std::fs::read(&path).unwrap();
        for (generation, status) in [
            (None, StatusCode::CONFLICT), (Some(json!(0)), StatusCode::CONFLICT), (Some(json!(2)), StatusCode::CONFLICT),
            (Some(json!("1")), StatusCode::BAD_REQUEST), (Some(json!(null)), StatusCode::BAD_REQUEST),
            (Some(json!(-1)), StatusCode::BAD_REQUEST), (Some(json!(9007199254740992u64)), StatusCode::BAD_REQUEST),
        ] {
            let mut body = json!({"lines":[]});
            if let Some(value) = generation {
                body["recognition_generation"] = value;
            }
            let (_, error) = request(&router, Some((2, body)), status).await;
            if status == StatusCode::CONFLICT {
                assert_eq!(error["error"], "project_changed");
                assert!(error["detail"].as_str().unwrap().contains(&t!("listen-recognition-changed")));
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(storage::snapshot(&ws, pid).unwrap().1, 2);
        }
        let (headers, saved) = request(&router, Some((2, current.clone())), StatusCode::OK).await;
        assert_eq!(headers["x-project-rev"], "3");
        assert_eq!(saved, current);

        let (repeat, revision) = storage::snapshot(&ws, pid).unwrap();
        storage::commit_recognition(&ws, pid, revision, repeat).unwrap();
        let (headers, latest) = request(&router, None, StatusCode::OK).await;
        assert_eq!(headers["x-project-rev"], "4");
        assert_eq!(latest["recognition_generation"], 2);
        let bytes = std::fs::read(&path).unwrap();
        let (_, error) = request(&router, Some((4, saved)), StatusCode::CONFLICT).await;
        assert_eq!(error["error"], "project_changed");
        assert!(error["detail"].as_str().unwrap().contains(&t!("listen-recognition-changed")));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(storage::snapshot(&ws, pid).unwrap().1, 4);
    }
}
