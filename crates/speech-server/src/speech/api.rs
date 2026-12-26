//! Маршруты проектов: создать (Speech из текста), список, проект со статусами блоков, запись целиком (ревизии Dub:
//! 409 на чужую правку), удаление в корзину системы, синтез и экспорт задачами, звук дублей и файлов экспорта.

pub(crate) use super::naming::safe_file;

use crate::app::{refuse, joined};
use std::collections::HashMap;
use std::path::Path;

use axum::extract::{Path as AxPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::speech::jobs as speech_jobs;

use crate::speech::jobs::SpeechPaths;
use crate::speech::project as sp;
use crate::speech::project::SpeechProject;
use crate::{jobs, AppState};

mod actions;
mod books;
mod exports;
mod project_input;
mod takes;
mod tracks;

pub use actions::{ab, auto_cast, check, export_check, fix, fragment, lint, quality, timeline};
pub use books::{book_chapter, book_preview, from_book};
pub use exports::{export, export_file, export_reveal, export_save_as, exports_list, exports_to_folder, renders, save_export};
pub use project_input::{create, from_subtitles, replace_text};
pub use takes::{media_file, media_peaks, own_ref, take_file, take_peaks};
pub use tracks::{music_studios, tracks_import, tracks_music, tracks_upload};

pub fn paths(st: &AppState) -> SpeechPaths {
    SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    }
}

/// Окно получает проект без словаря: он бывает в сотню тысяч записей и грузится отдельно, когда открыт. Ключи блоков
/// при этом считаются по полному словарю, иначе готовые дубли выглядели бы устаревшими.
fn shown(p: &SpeechPaths, project: &SpeechProject) -> Value {
    let keys = speech_jobs::keys_cached(p, project);
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    sp::with_status(&thin, &keys)
}

/// Карточка проекта для списка: вид, имя, время, число блоков и готовых.
fn summary(p: &SpeechPaths, dir: &Path) -> Option<Value> {
    let pid = dir.file_name()?.to_str()?.to_string();
    let text = std::fs::read_to_string(dir.join("project.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let mtime = std::fs::metadata(dir.join("project.json")).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let kind = v.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    let mut card = json!({ "pid": pid, "kind": kind, "mtime": mtime });
    if kind == sp::KIND {
        let mut project: SpeechProject = serde_json::from_value(v).ok()?;
        // словарь проекта лежит рядом отдельным файлом: без него ключ дубля не совпадёт и готовый блок выглядел бы
        // устаревшим. Нечитаемый словарь не прячет проект из списка: карточка остаётся, а причина видна в её поле —
        // счёт «готовых» при этом может быть занижен.
        if let Err(e) = crate::speech::attach_dictionary(&p.workspace, &pid, &mut project) {
            card["dictionary_error"] = json!(e);
        }
        let keys = speech_jobs::keys_cached(p, &project);
        let total = project.blocks().filter(|b| !b.hidden && !sp::says_nothing(&b.text)).count();
        let ready = project.blocks().filter(|b| sp::status(b, keys.get(&b.id).map(String::as_str).unwrap_or("")) == "ready").count();
        card["name"] = json!(project.name);
        card["created"] = json!(project.created);
        card["blocks"] = json!(total);
        card["ready"] = json!(ready);
    } else if kind == crate::listening::KIND {
        let project: crate::listening::ListenProject = serde_json::from_value(v).ok()?;
        if let Value::Object(extra) = crate::listening::summary(&project) {
            card.as_object_mut()?.extend(extra);
        }
    } else {
        return None;
    }
    Some(card)
}

/// GET /projects — проекты Speech и Listening, новые первыми.
pub async fn list(State(st): State<AppState>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || {
        let mut out: Vec<Value> = std::fs::read_dir(&p.workspace)
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|d| d.join("project.json").is_file()).filter_map(|d| summary(&p, &d)).collect())
            .unwrap_or_default();
        out.sort_by_key(|v| std::cmp::Reverse(v["mtime"].as_u64().unwrap_or(0)));
        out
    })
    .await);
    match res {
        Ok(v) => Json(json!({ "projects": v })).into_response(),
        Err(r) => r,
    }
}

/// GET /projects/{pid} — проект Speech со статусами блоков (Listening — как записан).
pub async fn get(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, String)> {
        if !sp::is_pid(&pid) {
            return Err((StatusCode::BAD_REQUEST, format!("bad project id {pid}")));
        }
        let file = crate::speech::project_path(&p.workspace, &pid);
        let text = std::fs::read_to_string(&file).map_err(|_| (StatusCode::NOT_FOUND, t!("speech-no-project", pid = pid.clone())))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{}: {e}", file.display())))?;
        if v.get("kind").and_then(Value::as_str) == Some(sp::KIND) {
            let mut project: SpeechProject = serde_json::from_value(v).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            crate::speech::attach_dictionary(&p.workspace, &pid, &mut project)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            return Ok(shown(&p, &project));
        }
        Ok(v)
    })
    .await);
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err((status, e))) => refuse(status, "no_project", e),
        Err(r) => r,
    }
}

/// PUT /projects/{pid} — проект Speech целиком (окно, undo, агент). Состояние, снятое до чужого сохранения, — 409.
pub async fn put(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let p = paths(&st);
    let parsed: SpeechProject = match serde_json::from_value(body) {
        Ok(project) => project,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_project", e.to_string()),
    };
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        // То же критическое сечение, что и у правки проекта (включая PUT /projects/{pid}/dictionary): иначе
        // автосохранение окна, прочитавшее проект до записи словаря, вернуло бы старый словарь поверх нового.
        crate::speech::edit(&p.workspace, &pid, |was| {
            let mut project = parsed;
            // Окно присылает проект без словаря (он сохраняется отдельным маршрутом): пустой словарь в теле не трогает
            // сохранённый. Непустой — запись старой версии, ей и следуем.
            if project.dictionary.is_empty() {
                project.dictionary = std::mem::take(&mut was.dictionary);
            }
            // A take whose edges moved is checked anew: the old verdict was about another part of its sound.
            sp::reset_moved_checks(&mut project, was);
            project.kind = sp::KIND.into();
            *was = project;
            shown(&p, was)
        })
    }))
    .await);
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(r) => r,
    }
}

/// DELETE /projects/{pid} — проект в корзину системы (восстанавливается оттуда).
pub async fn delete(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let dir = st.workspace.join(&pid);
    if !dir.join("project.json").is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_project", t!("speech-no-project", pid = pid));
    }
    match joined(tokio::task::spawn_blocking(move || trash::delete(&dir).map_err(|e| e.to_string())).await) {
        Ok(Ok(())) => {
            let by = crate::app::current_actor();
            crate::app::publish(json!({ "changed": "project", "pid": pid, "deleted": true, "by": by }));
            Json(json!({ "deleted": pid })).into_response()
        }
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "delete_failed", e),
        Err(r) => r,
    }
}

/// POST /projects/{pid}/restore — the project deleted last under this id taken back from the system's recycle bin.
pub async fn restore(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let dir = st.workspace.join(&pid);
    if dir.join("project.json").is_file() {
        return refuse(StatusCode::CONFLICT, "project_exists", t!("speech-restore-exists"));
    }
    let res = joined(tokio::task::spawn_blocking(move || restore_from_bin(&dir)).await);
    match res {
        Ok(Ok(())) => {
            let by = crate::app::current_actor();
            crate::app::publish(json!({ "changed": "project", "pid": pid, "restored": true, "by": by }));
            Json(json!({ "restored": pid })).into_response()
        }
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "restore_failed", e),
        Err(r) => r,
    }
}

/// The item of the system's recycle bin deleted last from `dir`, put back where it was.
#[cfg(not(target_os = "macos"))]
fn restore_from_bin(dir: &std::path::Path) -> Result<(), String> {
    let item = trash::os_limited::list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|i| i.original_path() == dir)
        .max_by_key(|i| i.time_deleted)
        .ok_or_else(|| t!("speech-restore-gone"))?;
    trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
}

/// macOS gives programs no way to list the Bin or put an item back from it; Finder's Put Back does it.
#[cfg(target_os = "macos")]
fn restore_from_bin(_dir: &std::path::Path) -> Result<(), String> {
    Err(t!("speech-restore-finder"))
}

pub async fn synth(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    super::synthesis::enqueue(&paths(&st), &st.jobs, pid, body).await
}

/// GET /projects/{pid}/queue — что ждёт своей очереди озвучки.
pub async fn queue(AxPath(pid): AxPath<String>) -> Json<Value> {
    Json(json!({ "queue": speech_jobs::queue_of(&pid) }))
}

/// GET /projects/{pid}/google — Gemini проекта: идущая пачка, итог последней задачи и история пачек.
pub async fn google_report(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    Json(crate::app::google::report(&st.workspace.join(&pid))).into_response()
}

/// DELETE /projects/{pid}/queue[/{n}] — убрать запрос из очереди или очистить её.
pub async fn queue_remove(AxPath((pid, n)): AxPath<(String, u64)>) -> Json<Value> {
    Json(json!({ "removed": speech_jobs::unqueue(&pid, Some(n)) }))
}

pub async fn queue_clear(AxPath(pid): AxPath<String>) -> Json<Value> {
    Json(json!({ "removed": speech_jobs::unqueue(&pid, None) }))
}

/// GET /history[?pid=] — все дубли (проекта или всех проектов) с параметрами, временем и скоростью: новые сверху.
pub async fn history(State(st): State<AppState>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let ws = st.workspace.clone();
    let only = q.get("pid").cloned();
    let rows = joined(
        tokio::task::spawn_blocking(move || {
            let mut rows: Vec<Value> = Vec::new();
            let dirs: Vec<String> = match &only {
                Some(pid) => vec![pid.clone()],
                None => std::fs::read_dir(&ws).map(|rd| rd.flatten().filter_map(|e| e.file_name().to_str().map(str::to_string)).filter(|n| sp::is_pid(n)).collect()).unwrap_or_default(),
            };
            for pid in dirs {
                let Ok(project) = crate::speech::load(&ws, &pid) else { continue };
                for b in project.blocks() {
                    for t in &b.takes {
                        rows.push(json!({
                            "pid": pid, "project": project.name, "block": b.id, "speaker": b.speaker,
                            "text": sp::visible_snippet(if t.text.is_empty() { &b.text } else { &t.text }),
                            "n": t.n, "file": t.file, "created": t.created, "duration": t.duration, "synth_secs": t.synth_secs,
                            "rtf": if t.duration > 0.0 { t.synth_secs / t.duration } else { 0.0 }, "first_ms": t.first_ms,
                            "seed": t.seed, "temperature": t.temperature, "top_k": t.top_k, "top_p": t.top_p, "max_tokens": t.max_tokens,
                            "voice": t.voice, "engine": t.engine, "source": t.source, "wer": t.qc.as_ref().map(|c| c.wer), "active": b.active == Some(t.n),
                        }));
                    }
                }
            }
            rows.sort_by(|a, b| b["created"].as_u64().cmp(&a["created"].as_u64()));
            rows
        })
        .await,
    );
    match rows {
        Ok(rows) => Json(json!({ "takes": rows })).into_response(),
        Err(r) => r,
    }
}

/// Карточка проекта в списке: словарь лежит отдельным файлом, но готовность блоков считается по нему.
#[cfg(test)]
mod summary_tests {
    use super::*;
    use crate::text::pron_dict::Entry;

    #[tokio::test]
    async fn a_project_card_counts_ready_blocks_by_the_side_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = paths(&state);
        let mut project = sp::from_text("P", "Замок стоял.", "Narrator");
        project.settings.lang = "ru".into();
        let block = project.chapters[0].blocks[0].clone();
        project.dictionary = vec![Entry { id: "e1".into(), find: "замок".into(), say: "з+амок".into(), ..Default::default() }];
        let key = speech_jobs::keys(&p, &project)[&block.id].clone();
        let mut thin = project.clone();
        thin.dictionary.clear();
        assert_ne!(speech_jobs::keys(&p, &thin)[&block.id], key, "правило меняет ключ дубля");
        project.chapters[0].blocks[0].active = Some(1);
        project.chapters[0].blocks[0].takes.push(sp::Take { n: 1, file: "take.flac".into(), duration: 1.0, created: 1, key, ..Default::default() });
        let pid = "card1";
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let card = summary(&p, &p.workspace.join(pid)).unwrap();
        assert_eq!((card["blocks"].clone(), card["ready"].clone()), (json!(1), json!(1)));
    }

    /// The whole-project save takes the same read-modify-write lock as the dictionary save: an autosave that read the
    /// project before a dictionary PUT must not write its old dictionary back after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_project_save_waits_for_the_shared_project_lock() {
        use axum::body::Body;
        use axum::http::{header, Request};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = state.workspace.clone();
        let pid = "lock1";
        let project = sp::from_text("P", "Hello", "Narrator");
        crate::speech::save(&ws, pid, &project).unwrap();
        let body = serde_json::to_value(&project).unwrap();
        let app = crate::build_router(state);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        // держим замок правки, как это делает словарный PUT или фоновая задача
        let holder = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, pid, |_project| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let request = Request::builder()
            .method("PUT")
            .uri(format!("/projects/{pid}"))
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let mut call = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
        let early = tokio::time::timeout(std::time::Duration::from_millis(150), &mut call).await;
        assert!(early.is_err(), "the whole-project PUT waits for the project's read-modify-write lock");
        go_tx.send(()).unwrap();
        let response = call.await.unwrap();
        holder.join().unwrap();
        assert!(response.status().is_success());
        assert_eq!(crate::speech::load(&ws, pid).unwrap().name, "P");
    }

    /// An unreadable dictionary keeps the project in the list: the ready count may be off, but the card names the reason.
    #[tokio::test]
    async fn a_broken_dictionary_keeps_the_card_and_names_the_error() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = paths(&state);
        let project = sp::from_text("P", "Замок стоял.", "Narrator");
        let pid = "card2";
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        std::fs::write(p.workspace.join(pid).join("dictionary.json"), b"{ not a dictionary").unwrap();
        let card = summary(&p, &p.workspace.join(pid)).expect("the project stays in the list");
        assert_eq!((card["blocks"].clone(), card["name"].clone()), (json!(1), json!("P")));
        let error = card["dictionary_error"].as_str().expect("the card names the unreadable dictionary");
        assert!(error.contains("dictionary.json"), "{error}");
    }
}

/// POST /projects/{pid}/dictionary/try {phrase, rule, voice?} — правило словаря на слух: фраза как написана и с этим
/// правилом, движком проекта; задача озвучки отвечает файлами и тем, что движок прочтёт.
pub async fn try_rule(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let phrase = body.get("phrase").and_then(Value::as_str).unwrap_or_default().to_string();
    let rule: crate::text::pron_dict::Entry = match body.get("rule").cloned().map(serde_json::from_value::<crate::text::pron_dict::Entry>) {
        Some(Ok(rule)) if !rule.find.trim().is_empty() => rule,
        Some(Ok(_)) => return refuse(StatusCode::BAD_REQUEST, "bad_rule", "the rule finds nothing: find is empty"),
        Some(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_rule", e.to_string()),
        None => return refuse(StatusCode::BAD_REQUEST, "bad_rule", "rule is required"),
    };
    let voice = body.get("voice").and_then(Value::as_str).map(str::to_string);
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::try_rule(&p, &pid2, &phrase, rule, voice, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// GET /projects/{pid}/tries/{file} — звук проверки правила на слух.
pub async fn try_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = st.workspace.join(&pid).join("tries").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, None).await
}

/// GET /engines — капабилити-манифест движков: окно строит из него контролы.
pub async fn engines(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "engines": crate::engines::for_window(&st.models_root) }))
}

pub async fn tags(Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("engine").map(String::as_str).unwrap_or("higgs");
    let Some(engine) = crate::engines::get(id) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("speech-engine-unknown", engine = id.to_string()));
    };
    let cats: Vec<Value> = engine.tags.iter().map(|(c, values)| json!({ "category": c, "values": values })).collect();
    Json(json!({ "engine": engine.id, "format": engine.tag_format, "direction": engine.direction, "direction_presets_only": engine.direction_presets_only, "sentence_tags": engine.sentence_tags, "glued_tags": engine.glued_tags, "categories": cats })).into_response()
}

#[derive(serde::Deserialize)]
pub struct StressReq {
    text: String,
    #[serde(default)]
    lang: String,
}

/// POST /text/stress — ударения и «ё» русского текста (RUAccent): текст с `+` и пословный разбор для подсветки
/// спорных омографов и «ё». Ручные `+` остаются как были.
pub async fn stress(State(st): State<AppState>, Json(req): Json<StressReq>) -> Response {
    if !crate::engines::stress::is_russian(&req.text, &req.lang) {
        return Json(json!({ "text": req.text, "words": [], "russian": false })).into_response();
    }
    if !crate::engines::stress::installed(&st.repo_root) {
        return refuse(StatusCode::CONFLICT, "stress-model-missing", t!("stress-model-missing"));
    }
    let models_root = st.models_root.clone();
    let done = joined(tokio::task::spawn_blocking(move || crate::engines::stress::shared(&models_root).and_then(|s| s.annotate(&req.text))).await);
    match done {
        Ok(Ok(r)) => Json(json!({ "text": r.text, "words": r.words, "russian": true })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "stress-failed", t!("stress-failed", detail = e)),
        Err(resp) => resp,
    }
}

#[derive(serde::Deserialize)]
pub struct DirectSpeechReq {
    text: String,
}

/// POST /text/direct-speech — a paragraph's direct speech apart from the author's words, in order; a text of several
/// paragraphs is cut paragraph by paragraph.
pub async fn direct_speech(Json(req): Json<DirectSpeechReq>) -> Response {
    let parts: Vec<Value> = req
        .text
        .split("\n\n")
        .flat_map(|p| crate::text::direct_speech::split(&p.split_whitespace().collect::<Vec<_>>().join(" ")))
        .map(|(speech, text)| json!({ "speech": speech, "text": text }))
        .collect();
    Json(json!({ "parts": parts, "speaker": t!("speech-lines") })).into_response()
}

/// POST /projects/{pid}/package {audio} — файл проекта для переноса в папку экспорта проекта.
pub async fn package(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let audio = body.get("audio").and_then(Value::as_bool).unwrap_or(true);
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || crate::speech::package::pack(&p, &pid, audio)).await) {
        Ok(Ok((file, bytes))) => Json(json!({ "file": file, "bytes": bytes })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "speechproj-failed", e),
        Err(r) => r,
    }
}

/// POST /speechproj/import (multipart `file`) — новый проект из файла переноса; голоса — в библиотеку.
pub async fn import_package(State(st): State<AppState>, mut multipart: axum::extract::Multipart) -> Response {
    let mut bytes: Option<Vec<u8>> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.bytes().await {
            Ok(b) => bytes = Some(b.to_vec()),
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    }
    let Some(bytes) = bytes else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file") };
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || crate::speech::package::unpack(&p, &bytes)).await) {
        Ok(Ok((pid, voices))) => Json(json!({ "project_id": pid, "voices_added": voices })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "speechproj-refused", e),
        Err(r) => r,
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use axum::Router;
    use tower::ServiceExt;

    fn request(method: &str, uri: &str, body: Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// A project as the window saved it: a name, settings, a cast, characters and a block whose take is on disk.
    fn saved_project(root: &Path) -> String {
        let pid = sp::new_id();
        let dir = root.join("workspace").join(&pid);
        std::fs::create_dir_all(dir.join("takes")).unwrap();
        std::fs::write(dir.join("takes/saved.wav"), b"RIFF").unwrap();
        let mut project = SpeechProject { name: "Книга".into(), ..Default::default() };
        project.settings.lang = "ru".into();
        project.settings.voice = Some("Рассказчик".into());
        project.cast.insert("Автор".into(), "Ливанов".into());
        project.characters.insert("Анна".into(), sp::Character { gender: "female".into(), age: "adult".into() });
        project.book = Some(sp::BookMeta { title: "Книга".into(), author: "Кто-то".into(), cover: None });
        project.chapters = vec![sp::Chapter {
            id: sp::new_id(),
            title: "Глава".into(),
            blocks: vec![sp::Block {
                id: sp::new_id(),
                speaker: "Автор".into(),
                text: "Старый текст.".into(),
                takes: vec![sp::Take { n: 1, file: "saved.wav".into(), duration: 1.5, ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        crate::speech::save(&root.join("workspace"), &pid, &project).unwrap();
        pid
    }

    /// The (speaker, text) of every block in the project the route answered with.
    fn blocks(project: &Value) -> Vec<(String, String)> {
        project["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|chapter| chapter["blocks"].as_array().into_iter().flatten())
            .map(|block| (block["speaker"].as_str().unwrap_or_default().to_string(), block["text"].as_str().unwrap_or_default().to_string()))
            .collect()
    }

    async fn create_and_reopen(app: &Router, body: Value) -> Value {
        let (status, result) = send(app, request("POST", "/projects", body)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert!(result.get("existing").is_none());
        let pid = result["project_id"].as_str().unwrap();
        assert!(sp::is_pid(pid));
        let (status, reopened) = send(app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{reopened}");
        assert_eq!(reopened, result["project"]);
        result
    }

    #[tokio::test]
    async fn corpus_projects_keep_only_the_selected_texts_and_the_studio_narrator() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let neighbor = saved_project(root.path());
        let state = AppState::new(root.path());
        let paths = paths(&state);
        let app = crate::build_router(state);
        let mut practice = std::collections::HashSet::new();
        for (id, lang, count) in [
            ("ru_acting", "ru", 24),
            ("ru_prosody", "ru", 5),
            ("zh_acting", "zh", 32),
            ("zh_acting_holdout", "zh", 4),
        ] {
            let result = create_and_reopen(&app, json!({
                "name": "  Pilot  ", "corpus": id, "text": "Ignored request text", "split": "lines",
                "files": [{"name": "other-book.txt", "text": "Ignored file text"}]
            })).await;
            let pid = result["project_id"].as_str().unwrap();
            assert_ne!(pid, neighbor);
            let saved = crate::speech::load(&paths.workspace, pid).unwrap();
            assert_eq!(saved.settings.lang, lang);
            assert_eq!(saved.blocks().count(), count);
            let mut expected = crate::speech::corpus::optional_project(id, "Pilot", &t!("speech-narrator")).unwrap();
            expected.created = saved.created;
            expected.chapters[0].id = saved.chapters[0].id.clone();
            for (block, actual) in expected.chapters[0].blocks.iter_mut().zip(saved.blocks()) {
                block.id = actual.id.clone();
                if id == "zh_acting" {
                    practice.insert(actual.text.clone());
                } else if id == "zh_acting_holdout" {
                    assert!(!practice.contains(&actual.text));
                }
            }
            assert_eq!(saved, expected, "{id}");
            assert_eq!(result["project"], shown(&paths, &expected), "{id}");
        }
    }

    #[tokio::test]
    async fn optional_corpora_skip_library_autopick_but_keep_an_explicit_voice() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        std::fs::create_dir_all(&state.voices_dir).unwrap();
        std::fs::write(state.voices_dir.join("Sample.wav"), b"RIFF").unwrap();
        let app = crate::build_router(state);
        let engine = crate::engines::DRAMA_TTS;
        let ordinary = create_and_reopen(&app, json!({"engine": engine, "text": "A book."})).await;
        assert_eq!(ordinary["project"]["settings"]["voice"], "Sample");
        assert_eq!(blocks(&ordinary["project"]), [(t!("speech-narrator"), "A book.".into())]);
        let hard = create_and_reopen(&app, json!({"engine": engine, "corpus": "ru_hard"})).await;
        assert_eq!(hard["project"]["settings"]["voice"], "Sample");
        let phrases: Vec<_> = crate::speech::corpus::phrases().iter().map(|p| (t!("speech-narrator"), p.text.to_string())).collect();
        assert_eq!(blocks(&hard["project"]), phrases);
        for id in ["ru_acting", "ru_prosody", "zh_acting", "zh_acting_holdout"] {
            let result = create_and_reopen(&app, json!({"engine": engine, "corpus": id})).await;
            let project: SpeechProject = serde_json::from_value(result["project"].clone()).unwrap();
            assert_eq!(project.settings.engine, engine);
            assert_eq!(project.settings.voice, None, "{id}");
            assert!(project.cast.is_empty() && project.blocks().all(|block| block.voice.is_none()));
            let explicit = create_and_reopen(&app, json!({"engine": engine, "corpus": id, "voice": "Sample"})).await;
            assert_eq!(explicit["project"]["settings"]["voice"], "Sample", "{id}");
        }
    }

    #[tokio::test]
    async fn invalid_corpora_are_refused_before_key_lookup_and_never_consume_the_key() {
        async fn reject_invalid(app: &Router) {
            for corpus in [
                json!("unknown"), json!("ru_drama_ipa"), json!(""), json!(" "), json!("ru_hard "),
                json!(" ru_acting"), json!("ZH_ACTING"), json!("../ru_acting"), json!(r"..\zh_acting"),
                json!("speech-studio-ru-acting.json"), Value::Null, json!(false), json!(42), json!([]), json!({}),
            ] {
                let body = json!({"key": "retry", "corpus": corpus, "text": "Not a book"});
                let (status, error) = send(app, request("POST", "/projects", body)).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{corpus}: {error}");
                assert_eq!(error["error"], "bad_project");
                let id = corpus.as_str().map_or_else(|| corpus.to_string(), str::to_string);
                assert_eq!(error["detail"], t!("speech-corpus-unknown", corpus = id));
            }
        }

        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let neighbor = saved_project(root.path());
        let workspace = root.path().join("workspace");
        let project_bytes = |pid: &str| std::fs::read(workspace.join(pid).join("project.json")).unwrap();
        let original = project_bytes(&neighbor);
        let app = crate::build_router(AppState::new(root.path()));
        let valid = json!({"key": "retry", "corpus": "zh_acting_holdout"});
        reject_invalid(&app).await;
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 1);
        assert_eq!(project_bytes(&neighbor), original);

        let created = create_and_reopen(&app, valid.clone()).await;
        assert_eq!(blocks(&created["project"]).len(), 4);
        let pid = created["project_id"].as_str().unwrap();
        let saved = project_bytes(pid);
        reject_invalid(&app).await;
        let (status, repeated) = send(&app, request("POST", "/projects", valid)).await;
        assert_eq!(status, StatusCode::OK, "{repeated}");
        assert_eq!(repeated["existing"], true);
        assert_eq!(repeated["project_id"], pid);
        assert_eq!(repeated["project"], created["project"]);
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 2);
        assert_eq!(project_bytes(&neighbor), original);
        assert_eq!(project_bytes(pid), saved);
    }

    #[tokio::test]
    async fn replacing_the_text_keeps_the_project_and_the_takes_of_the_removed_blocks() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (status, replaced) = send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "Первый абзац.\n\nВторой абзац.", "split": "blank" }))).await;
        assert_eq!(status, StatusCode::OK, "{replaced}");
        assert_eq!((replaced["name"].as_str(), replaced["settings"]["lang"].as_str()), (Some("Книга"), Some("ru")));
        assert_eq!((replaced["settings"]["voice"].as_str(), replaced["cast"]["Автор"].as_str()), (Some("Рассказчик"), Some("Ливанов")));
        assert_eq!(replaced["characters"]["Анна"]["age"].as_str(), Some("adult"));
        assert_eq!(replaced["book"]["title"].as_str(), Some("Книга"), "the book metadata stays");
        assert_eq!(
            blocks(&replaced),
            vec![
                (t!("speech-narrator"), "Первый абзац.".to_string()),
                (t!("speech-narrator"), "Второй абзац.".to_string())
            ],
            "unlabelled prose goes to the studio's narrator, not to a character of the old text"
        );
        assert!(root.path().join("workspace").join(&pid).join("takes/saved.wav").is_file(), "the take of a removed block stays on disk");
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(blocks(&read), blocks(&replaced), "the project file holds the replaced text");
    }

    #[tokio::test]
    async fn an_empty_text_clears_the_project_and_it_still_loads() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (status, cleared) = send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "", "split": "paragraphs" }))).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert_eq!(cleared["chapters"], json!([]), "no chapter is left");
        assert_eq!(cleared["cast"]["Автор"].as_str(), Some("Ливанов"), "the cast stays");
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "a cleared project still loads: {read}");
        assert_eq!(read["chapters"], json!([]));
    }

    #[tokio::test]
    async fn the_replace_route_refuses_no_text_and_an_unknown_split() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        for (body, key) in [
            (json!({ "split": "blank" }), "speech-text-required"),
            (json!({ "text": "Новый текст.", "split": "sentences" }), "speech-split-unknown"),
        ] {
            let (status, error) = send(&app, request("POST", &format!("/projects/{pid}/text"), body.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {error}");
            assert_eq!(error["error"].as_str(), Some("bad_project"));
            let detail = error["detail"].as_str().unwrap_or_default();
            assert!(!detail.is_empty() && detail != key, "the message comes from the catalogues: {error}");
        }
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(blocks(&read), vec![("Автор".to_string(), "Старый текст.".to_string())], "a refused replace leaves the project as it was");
    }

    #[tokio::test]
    async fn a_dialogue_first_project_keeps_the_character_as_the_speaker_and_replaces_text_with_the_narrator() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        let narrator = t!("speech-narrator");
        let pid = sp::new_id();
        // первый блок — реплика персонажа, проза рассказчика идёт дальше
        let project = sp::from_lines("Книга", "Анна: Ты опоздал.\nОлег: Автобус.\nОна вздохнула.", &narrator);
        assert_eq!(project.blocks().next().map(|b| b.speaker.as_str()), Some("Анна"), "the first block is a character's line");
        crate::speech::save(&ws, &pid, &project).unwrap();
        let app = crate::build_router(crate::AppState::new(root.path()));
        for body in [
            json!({ "text": "Новый текст.", "split": "blank" }),
            json!({ "text": "Новый текст.", "split": "blank", "narrator": "Рассказчик" }),
        ] {
            let (status, replaced) = send(&app, request("POST", &format!("/projects/{pid}/text"), body.clone())).await;
            assert_eq!(status, StatusCode::OK, "{body}: {replaced}");
            let expected = body["narrator"].as_str().map(str::to_string).unwrap_or_else(|| narrator.clone());
            assert_eq!(
                blocks(&replaced),
                vec![(expected, "Новый текст.".to_string())],
                "{body}: the unlabelled prose is the narrator's, not the first dialogue speaker's"
            );
        }
    }

    /// The whole-project save takes the same read-modify-write lock as a background job and the text replacement: a PUT
    /// that read the project before another save must not write its old chapters back after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_project_save_waits_for_the_shared_project_lock() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let ws = root.path().join("workspace");
        let project = crate::speech::load(&ws, &pid).unwrap();
        let body = serde_json::to_value(&project).unwrap();
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let edit_pid = pid.clone();
        // a background edit holds the project inside speech::edit until released
        let background = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, &edit_pid, |_project| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let save = {
            let app = app.clone();
            let pid = pid.clone();
            tokio::spawn(async move { send(&app, request("PUT", &format!("/projects/{pid}"), body)).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(!save.is_finished(), "the whole-project PUT waits for the project's read-modify-write lock");
        go_tx.send(()).unwrap();
        let (status, _) = save.await.unwrap();
        background.join().unwrap();
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_replacement_waits_for_another_edit_and_does_not_lose_its_change() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let ws = root.path().join("workspace");
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let edit_pid = pid.clone();
        // фоновая правка (движок, задача) держит проект внутри speech::edit, пока не отпустят
        let background = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, &edit_pid, |project| {
                project.name = "Новое имя".into();
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let replacement = {
            let app = app.clone();
            let pid = pid.clone();
            tokio::spawn(async move { send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "Новый текст.", "split": "blank" }))).await })
        };
        // замена не может сохранить проект, пока замок правки занят: даём ей дойти до замка и отпускаем
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        go_tx.send(()).unwrap();
        let (status, replaced) = replacement.await.unwrap();
        background.join().unwrap();
        assert_eq!(status, StatusCode::OK, "{replaced}");
        let (_, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(read["name"].as_str(), Some("Новое имя"), "the replacement keeps the change the other edit made");
        assert_eq!(blocks(&read), vec![(t!("speech-narrator"), "Новый текст.".to_string())], "the replacement is the one saved");
    }
}
