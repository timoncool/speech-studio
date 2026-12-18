//! Маршруты проектов: создать (Speech из текста), список, проект со статусами блоков, запись целиком (ревизии Dub:
//! 409 на чужую правку), удаление в корзину системы, синтез и экспорт задачами, звук дублей и файлов экспорта.

pub(crate) use super::naming::safe_file;

use crate::app::{refuse, joined};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::extract::{Path as AxPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::speech::jobs as speech_jobs;
use crate::speech::book_operations::{BookOperation, Cancel};
use crate::speech::jobs::ExportOpts;

use crate::speech::jobs::SpeechPaths;
use crate::speech::project as sp;
use crate::speech::project::SpeechProject;
use crate::{jobs, AppState};
use crate::text::pron_dict;



pub fn paths(st: &AppState) -> SpeechPaths {
    SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    }
}

fn own_ref_lang<'a>(project: &'a SpeechProject, bid: &str) -> &'a str {
    project.blocks().find(|block| block.id == bid).map(|block| project.lang_of(block)).unwrap_or(&project.settings.lang)
}

fn kept_take_filename(bid: &str, n: u32, samples: &[f32]) -> String {
    let mut hash = blake3::Hasher::new();
    for sample in samples {
        hash.update(&sample.to_le_bytes());
    }
    format!("{bid}-{n}-{}.flac", &hash.finalize().to_hex()[..12])
}

/// Окно получает проект без словаря: он бывает в сотню тысяч записей и грузится отдельно, когда открыт. Ключи блоков
/// при этом считаются по полному словарю, иначе готовые дубли выглядели бы устаревшими.
fn shown(p: &SpeechPaths, project: &SpeechProject) -> Value {
    let keys = speech_jobs::keys_cached(p, project);
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    thin.director_baselines.clear();
    thin.director_annotations = Default::default();
    sp::with_status(&thin, &keys)
}

/// Карточка проекта для списка: вид, имя, время, число блоков и готовых.
fn summary(p: &SpeechPaths, dir: &Path, global: &std::cell::OnceCell<Vec<pron_dict::Entry>>) -> Option<Value> {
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
        let keys = if project.blocks().any(|b| !b.hidden && b.review != "approved" && b.active.is_some()) {
            speech_jobs::keys_for_listing(p, &project, global.get_or_init(|| pron_dict::load_global(&p.repo_root)))
        } else {
            Default::default()
        };
        let (mut total, mut ready) = (0, 0);
        for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing_in(&project, b)) {
            total += 1;
            if b.active.is_some() && sp::status(&project, b, keys.get(&b.id).map(String::as_str).unwrap_or("")) == "ready" {
                ready += 1;
            }
        }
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
        let global = std::cell::OnceCell::new();
        let mut out: Vec<Value> = std::fs::read_dir(&p.workspace)
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|d| d.join("project.json").is_file()).filter_map(|d| summary(&p, &d, &global)).collect())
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

/// Проект Speech с ключом инструмента агента.
fn keyed_project(workspace: &Path, key: &str) -> Option<(String, SpeechProject)> {
    std::fs::read_dir(workspace).ok()?.flatten().find_map(|e| {
        let pid = e.file_name().to_string_lossy().into_owned();
        let project = crate::speech::load(workspace, &pid).ok()?;
        (project.key == key).then_some((pid, project))
    })
}

/// The engine settings a request may give a new project, each over the engine's default; an engine reads those it has.
struct SamplingArgs {
    temperature: Option<f64>,
    top_k: Option<u32>,
    top_p: Option<f64>,
    max_tokens: Option<u32>,
    steps: Option<u32>,
}

impl SamplingArgs {
    fn of(body: &Value) -> Self {
        let float = |n: &str| body.get(n).and_then(Value::as_f64);
        let int = |n: &str| body.get(n).and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32);
        SamplingArgs { temperature: float("temperature"), top_k: int("top_k"), top_p: float("top_p"), max_tokens: int("max_tokens"), steps: int("steps") }
    }
}

/// POST /projects {name, text?, voice?, lang?, seed?, temperature?, top_k?, top_p?, max_tokens?, loudness?} — новый проект
/// Speech: текст режется на блоки (абзацы или диалог); `seed` фиксирует сид дублей, остальное — настройки проекта.
pub async fn create(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let name = body.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| t!("speech-untitled"));
    let text = body.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    let voice = body.get("voice").and_then(Value::as_str).map(str::to_string).filter(|v| !v.is_empty());
    let lang = body.get("lang").and_then(Value::as_str).map(str::to_string);
    let p = paths(&st);
    let split = body.get("split").and_then(Value::as_str).unwrap_or("paragraphs").to_string();
    let key = body.get("key").and_then(Value::as_str).unwrap_or("").to_string();
    let engine = body.get("engine").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_string);
    let direction = body.get("direction").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    let seed = body.get("seed").and_then(Value::as_u64);
    let sampling = SamplingArgs::of(&body);
    let loudness = body.get("loudness").and_then(Value::as_str).filter(|l| !l.is_empty()).map(str::to_string);
    let corpus = body.get("corpus").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string);
    if let Some(c) = corpus.as_deref().filter(|c| *c != "ru_hard") {
        return refuse(StatusCode::BAD_REQUEST, "bad_project", t!("speech-corpus-unknown", corpus = c.to_string()));
    }
    let named = body.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
    if !key.is_empty() {
        if let Some((pid, project)) = keyed_project(&p.workspace, &key) {
            return Json(json!({ "project_id": pid, "project": shown(&p, &project), "existing": true })).into_response();
        }
    }
    let files: Vec<(String, String)> = body
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| Some((f.get("name")?.as_str()?.to_string(), f.get("text")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<(String, Value), String> {
        let narrator = t!("speech-narrator");
        let mut project = if corpus.is_some() {
            crate::speech::corpus::project(&if named { name } else { t!("speech-corpus-name") }, &narrator)
        } else if !files.is_empty() {
            sp::from_files_split(&name, &files, &narrator, &split)
        } else if split == "markers" {
            sp::from_marked_text(&name, &text, &narrator)
        } else if split == "lines" {
            sp::from_lines(&name, &text, &narrator)
        } else if split == "blank" {
            sp::from_blank_lines(&name, &text, &narrator)
        } else {
            sp::from_text(&name, &text, &narrator)
        };
        sp::ensure_first_block(&mut project, &narrator);
        project.settings.voice = voice;
        if let Some(l) = lang {
            project.settings.lang = l;
        }
        if let Some(e) = engine {
            // the setup component's id names the same engine
            let e = if e == crate::engines::supertonic::DIR { crate::engines::supertonic::ENGINE.to_string() } else { e };
            let Some(manifest) = crate::engines::get(&e) else {
                return Err(t!("speech-engine-unknown", engine = e));
            };
            project.settings.params.engine_defaults(&manifest);
            project.settings.engine = e;
        }
        if let Some(seed) = seed {
            project.settings.params.seed_mode = "fixed".into();
            project.settings.params.seed = seed % crate::engines::tts_host::SEED_RANGE;
        }
        let params = &mut project.settings.params;
        if let Some(v) = sampling.temperature {
            params.temperature = v;
        }
        if let Some(v) = sampling.top_k {
            params.top_k = v;
        }
        if let Some(v) = sampling.top_p {
            params.top_p = v;
        }
        if let Some(v) = sampling.max_tokens {
            params.max_tokens = v;
        }
        if let Some(v) = sampling.steps {
            params.steps = v;
        }
        if let Some(l) = loudness {
            project.settings.loudness = l;
        }
        // an engine that speaks only a library voice gets one, as the window offers it, so voicing does not fail for it
        if project.settings.voice.is_none() {
            if let Some(m) = crate::engines::get(&project.settings.engine).filter(|m| m.needs_voice && m.presets.is_empty()) {
                // under «auto» the voice is of the language the project's text is read in, not the library's first by name
                let text: String = project.blocks().map(|b| b.text.as_str()).take(20).collect::<Vec<_>>().join(" ");
                let lang = crate::text::prep::block_lang(&text, &project.settings.lang);
                project.settings.voice = crate::voices::default_voice(&p.voices_dir, &lang, m.ref_text_required);
            }
        }
        crate::speech::validate(&project)?;
        project.key = key;
        if !direction.is_empty() {
            for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
                b.direction = direction.clone();
            }
        }
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project)?;
        Ok((pid, shown(&p, &project)))
    }))
    .await);
    match res {
        Ok(Ok((pid, project))) => Json(json!({ "project_id": pid, "project": project })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid} — проект Speech со статусами блоков (Listening — как записан). A Speech answer names the revision
/// its project and its side dictionary were read at, as one snapshot.
pub async fn get(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || -> Result<(Value, Option<u64>), (StatusCode, String)> {
        if !sp::is_pid(&pid) {
            return Err((StatusCode::BAD_REQUEST, format!("bad project id {pid}")));
        }
        let file = crate::speech::project_path(&p.workspace, &pid);
        let text = std::fs::read_to_string(&file).map_err(|_| (StatusCode::NOT_FOUND, t!("speech-no-project", pid = pid.clone())))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{}: {e}", file.display())))?;
        if v.get("kind").and_then(Value::as_str) == Some(sp::KIND) {
            // the revision and both files are read under one publication guard: an answer cannot pair the rules and the
            // revision of two different saves
            let (project, rev) = crate::speech::load_with_revision(&p.workspace, &pid)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            return Ok((shown(&p, &project), Some(rev)));
        }
        if v.get("kind").and_then(Value::as_str) == Some(crate::listening::KIND) {
            // a Listening project names the revision its body was read at too, under the listening publication guard
            let (body, rev) = crate::listening::load_value_with_revision(&p.workspace, &pid)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            return Ok((body, Some(rev)));
        }
        Ok((v, None))
    })
    .await);
    match res {
        Ok(Ok((v, rev))) => {
            let mut response = Json(v).into_response();
            if let Some(rev) = rev {
                response.headers_mut().insert(crate::app::REV_HEADER, axum::http::HeaderValue::from(rev));
            }
            response
        }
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
        let mut project = parsed;
        super::storage::edit_checked(&p.workspace, &pid, |was| {
            // A take whose edges moved is checked anew: its old verdict covered different audio.
            sp::reset_moved_checks(&mut project, was);
            let old: HashMap<_, _> = was.blocks().map(|block| (block.id.as_str(), block)).collect();
            for b in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
                if b.review == "approved" && b.approved_take.is_none() {
                    if let Some(previous) = old.get(b.id.as_str()).filter(|old| old.review == "approved" && old.approved_take.is_some()) {
                        b.approved_take = previous.approved_take.filter(|n| b.takes.iter().any(|take| take.n == *n));
                        b.approved_take_inferred = b.approved_take.is_some() && previous.approved_take_inferred;
                    } else {
                        b.approved_take = b.active;
                        b.approved_take_inferred = false;
                    }
                } else if b.review.is_empty() {
                    b.approved_take = None;
                    b.approved_take_inferred = false;
                }
            }
            if project.dictionary.is_empty() {
                project.dictionary = std::mem::take(&mut was.dictionary);
            }
            project.director_baselines = std::mem::take(&mut was.director_baselines);
            project.director_annotations = std::mem::take(&mut was.director_annotations);
            project.kind = sp::KIND.into();
            *was = project;
            Ok(shown(&p, was))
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

/// POST /projects/{pid}/text {text, split?, narrator?} — заменить весь текст проекта (пустой текст очищает проект): блоки
/// старого текста убираются, имя, настройки, роли и метаданные книги остаются; дубли убранных блоков остаются на диске.
pub async fn replace_text(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let Some(text) = body.get("text").and_then(Value::as_str) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_project", t!("speech-text-required"));
    };
    let text = text.to_string();
    // the default split is for an omitted option only: a supplied value of another type is refused, not silently replaced
    let split = match body.get("split") {
        None => "paragraphs".to_string(),
        Some(Value::String(split)) => split.clone(),
        Some(other) => {
            return refuse(StatusCode::BAD_REQUEST, "bad_project", t!("speech-split-unknown", split = other.to_string()))
        }
    };
    if !["paragraphs", "blank", "lines"].contains(&split.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "bad_project", t!("speech-split-unknown", split = split.clone()));
    }
    let given_narrator = body.get("narrator").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        // Замена идёт под общим замком правок проекта: иначе фоновая задача успела бы сохранить свой старый снимок
        // поверх нового текста. Имя рассказчика — названное вызывающим или студийное: первый говорящий в диалоге —
        // персонаж, а не рассказчик.
        crate::speech::edit(&p.workspace, &pid, |project| {
            let narrator = given_narrator.clone().unwrap_or_else(|| t!("speech-narrator"));
            let title = project.chapters.first().map(|chapter| chapter.title.clone()).unwrap_or_default();
            project.chapters = sp::chapters_from_text(&text, &split, &narrator, &title);
            shown(&p, project)
        })
    }))
    .await);
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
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
    let (pid2, dir2) = (pid.clone(), dir.clone());
    match joined(tokio::task::spawn_blocking(move || crate::speech::with_writer(dir2.parent().expect("workspace contains the project"), &pid2, || trash::delete(&dir2).map_err(|e| e.to_string()))).await) {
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
    let (pid2, dir2) = (pid.clone(), dir.clone());
    let res = joined(tokio::task::spawn_blocking(move || crate::speech::with_writer(dir2.parent().expect("workspace contains the project"), &pid2, || restore_from_bin(&dir2))).await);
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

/// GET /projects/{pid}/timeline — блоки проекта на общей шкале экспорта с перекрытиями.
pub async fn timeline(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let ws = p.workspace.clone();
    match joined(tokio::task::spawn_blocking(move || {
        let project = crate::speech::load(&ws, &pid).map_err(|e| (StatusCode::NOT_FOUND, "no_project", e))?;
        speech_jobs::timeline_for(&p, &pid, &project).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, "timeline_failed", e))
    }).await) {
        Ok(Ok(rows)) => Json(json!({ "blocks": rows })).into_response(),
        Ok(Err((code, kind, e))) => refuse(code, kind, e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/export-check — что мешает экспорту.
pub async fn quality(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::quality(&p, &project))).await) {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// A failed take mended where it went wrong, or the block voiced again when it cannot be.
pub async fn fix(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::fix_take(&p, &pid2, &bid, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// POST /projects/{pid}/blocks/{bid}/fragment {from, to, text, expect_text?, expect_take?} — `text` replaces the chars
/// `from..to` (Unicode scalar indices) of the block's text and is voiced again in the block's voice and direction, put in
/// place of the words it replaced in the active take by the word times the check heard; a job. `expect_text`/`expect_take`
/// name the text and active take the window measured the range on: a block changed while the job waited in the queue is
/// refused. An agent that reads the block it passes the range for sends neither.
pub async fn fragment(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, Json(body): Json<Value>) -> Response {
    let project = match crate::speech::load(&st.workspace, &pid) {
        Ok(project) => project,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let from = body.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
    let to = body.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
    let phrase = body.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    // a window measures the range on the block it shows and sends the expectations; an agent sends neither, and the range
    // it passes names the block as it is when the request arrives — that block is snapshotted here, before the job waits
    let source = match body.get("expect_text").and_then(Value::as_str) {
        Some(text) => Some(speech_jobs::FragmentSource {
            text: text.to_string(),
            take: body.get("expect_take").and_then(Value::as_u64).map(|n| n as u32),
        }),
        None => project.blocks().find(|b| b.id == bid).map(|b| speech_jobs::FragmentSource { text: b.text.clone(), take: b.active }),
    };
    if to <= from || phrase.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", t!("speech-fragment-bad-range"));
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let bid2 = bid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::revoice_range(&p, &pid2, &bid2, from, to, &phrase, source.as_ref(), &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}
/// A blind comparison: a take of the block by each of two engines (and voices), for the window to play unnamed.
pub async fn ab(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let sides: Vec<sp::AbSide> = match serde_json::from_value(body.get("sides").cloned().unwrap_or(Value::Null)) {
        Ok(s) => s,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_ab", e.to_string()),
    };
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::ab_takes(&p, &pid2, &bid, &sides, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// The ready takes checked by recognition now: `ids`, or all not checked yet.
pub async fn check(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let ids: Option<Vec<String>> = body.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::check_ready(&p, &pid2, ids.as_deref(), &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

pub async fn export_check(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::export_check(&p, &pid, &project))).await);
    match res {
        Ok(Ok(problems)) => Json(json!({ "problems": problems })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/lint — what would go wrong voicing the project, block by block, before voicing it.
pub async fn lint(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::lint(&p, &project))).await);
    match res {
        Ok(Ok(issues)) => Json(json!({ "issues": issues })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/auto-cast — a library voice for each character with no voice in the cast, by its gender, age
/// and the project's language; nothing is changed, the window or the agent puts the voices into the cast.
pub async fn auto_cast(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(
        tokio::task::spawn_blocking(move || {
            crate::speech::load(&p.workspace, &pid).map(|project| {
                let (library, _) = crate::voices::list(&p.voices_dir);
                crate::speech::auto_cast::propose(&project, &library, &t!("speech-narrator"))
            })
        })
        .await,
    );
    match res {
        Ok(Ok(picks)) => Json(json!({ "picks": picks.into_iter().map(|(speaker, voice)| json!({ "speaker": speaker, "voice": voice })).collect::<Vec<_>>() })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// POST /projects/{pid}/blocks/{bid}/ref (multipart: file, text?, whole?, keep?) — свой реф реплики: звук в `refs/`
/// проекта (WAV 24 кГц моно), его текст (пустой — распознаётся), «весь клип в контекст»; `keep` оставляет саму запись
/// дублем блока: её текст становится текстом блока, а переозвученная фраза встаёт поверх записи.
pub async fn own_ref(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, mut multipart: axum::extract::Multipart) -> Response {
    if !sp::is_pid(&pid) || !sp::is_pid(&bid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("{pid}/{bid}"));
    }
    let p = paths(&st);
    // extraction and recognition take a while and the editor stays writable: the block and key a kept recording is for
    // are snapshotted before the body is read, so an autosave during a slow upload cannot become the baseline the kept
    // recording then overwrites
    let (snapshot_paths, snapshot_pid, snapshot_bid) = (p.clone(), pid.clone(), bid.clone());
    let expected = match joined(tokio::task::spawn_blocking(move || {
        let project = crate::speech::load(&snapshot_paths.workspace, &snapshot_pid)?;
        let snapshot = project.blocks().find(|b| b.id == snapshot_bid).map(|block| {
            let key = speech_jobs::key_for_text(&snapshot_paths, &project, block, &block.text);
            (block.clone(), key)
        });
        Ok::<_, String>(snapshot)
    }).await) {
        Ok(Ok(Some(snapshot))) => snapshot,
        Ok(Ok(None)) => return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-no-block", id = bid)),
        Ok(Err(e)) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => return r,
    };
    let (mut bytes, mut name, mut text, mut whole, mut keep) = (Vec::new(), String::new(), String::new(), false, false);
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name().unwrap_or("") {
            "file" => {
                name = field.file_name().unwrap_or("ref.wav").to_string();
                match field.bytes().await {
                    Ok(b) => bytes = b.to_vec(),
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                }
            }
            "text" => text = field.text().await.unwrap_or_default(),
            "whole" => whole = matches!(field.text().await.unwrap_or_default().as_str(), "1" | "true"),
            "keep" => keep = matches!(field.text().await.unwrap_or_default().as_str(), "1" | "true"),
            _ => {}
        }
    }
    if bytes.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_file", t!("speech-own-ref-no-file"));
    }
    // the blocking part takes the paths and strings; the handler keeps its own copies to load the project and answer
    let (p_after, pid_after, bid_after) = (p.clone(), pid.clone(), bid.clone());
    let failed_import_file = format!("{bid}-{}.wav", &blake3::hash(&bytes).to_hex()[..8]);
    let imported = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Imported, String> {
        let project = crate::speech::load(&p.workspace, &pid)?;
        let refs = p.workspace.join(&pid).join("refs");
        std::fs::create_dir_all(&refs).map_err(|e| format!("{}: {e}", refs.display()))?;
        let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("wav").to_ascii_lowercase();
        let file = format!("{bid}-{}.wav", &blake3::hash(&bytes).to_hex()[..8]);
        let wav = refs.join(&file);
        let mut created_ref = false;
        if !wav.is_file() {
            let tmp = tempfile::Builder::new().prefix(".upload-").tempdir_in(&refs).map_err(|e| e.to_string())?;
            let raw = tmp.path().join(format!("clip.{ext}"));
            let rendered = tmp.path().join("reference.wav");
            std::fs::write(&raw, &bytes).map_err(|e| format!("{}: {e}", raw.display()))?;
            crate::audio::media::extract_audio(&raw, &rendered, crate::speech::jobs::SR, 1)?;
            if let Err(e) = std::fs::rename(&rendered, &wav) {
                if !wav.is_file() {
                    return Err(format!("{}: {e}", wav.display()));
                }
            } else {
                created_ref = true;
            }
        }
        let lang = own_ref_lang(&project, &bid);
        let text = if text.trim().is_empty() { crate::app::recognition::transcribe(&p.repo_root, &p.models_root, &wav, lang, &name)?.text } else { text.trim().to_string() };
        let samples = if keep { Some(crate::audio::wavio::read_mono_f32(&wav)?) } else { None };
        Ok(Imported { file, text, samples, expected: keep.then_some(expected), created_ref })
    }))
    .await);
    let imported = match imported {
        Ok(Ok(imported)) => imported,
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => {
            if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &failed_import_file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", format!("{e:?}; reference cleanup failed: {cleanup}")); }
            return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e);
        }
        Ok(Err(e)) => {
            if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &failed_import_file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", format!("{e:?}; reference cleanup failed: {cleanup}")); }
            return refuse(StatusCode::BAD_REQUEST, "bad_ref", e);
        }
        Err(r) => return r,
    };
    if keep {
        let Imported { file, text, samples, expected, created_ref } = imported;
        let Some((samples, sr)) = samples else {
            if created_ref { if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", cleanup); } }
            return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-own-ref-no-file"));
        };
        let Some((expected, expected_key)) = expected else {
            if created_ref { if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", cleanup); } }
            return refuse(StatusCode::BAD_REQUEST, "bad_ref", t!("speech-no-block", id = bid_after));
        };
        // `check_takes` asks the engine host for room and unloads the voicing model: it runs in the global job worker, where
        // a synthesis of any project is not in flight any more, never in this upload's blocking task beside one
        let (p2, pid2, bid2) = (p_after.clone(), pid_after.clone(), bid_after.clone());
        let created_file = file.clone();
        let job: jobs::JobFn = Box::new(move |_progress| {
            let (n, before, kept_key) = keep_recording(&p2, &pid2, &bid2, &file, &text, whole, &samples, sr, &expected, &expected_key)?;
            let checked = match speech_jobs::check_takes(&p2, &pid2, &std::collections::BTreeMap::from([(bid2.clone(), vec![n])]), true, true, &|_| {}) {
                Ok(checked) => checked,
                Err(e) => {
                    // the mandatory check could not run: an unchecked recording must not stay the block's take
                    if let Err(undo) = undo_keep_recording(&p2, &pid2, &bid2, n, &before, &text, &file, whole) {
                        return Err(format!("{e}; the kept recording could not be undone: {undo}"));
                    }
                    if created_ref { remove_unreferenced_own_ref(&p2, &pid2, &file)?; }
                    return Err(e);
                }
            };
            // the check read another script than the block has now: its verdict is no verdict on this recording
            if checked.skipped.iter().any(|id| id == &bid2) {
                let e = t!("speech-recording-edited");
                if let Err(undo) = undo_keep_recording(&p2, &pid2, &bid2, n, &before, &text, &file, whole) {
                    return Err(format!("{e}; the kept recording could not be undone: {undo}"));
                }
                if created_ref { remove_unreferenced_own_ref(&p2, &pid2, &file)?; }
                return Err(e);
            }
            // the verdict is the imported take's: when another window selected a take during the check, the block's status
            // is that take's to decide — the guard is inside the same transaction as the status write. The snapshot
            // validated is the one the checker actually read, so a script changed and restored while the audio was checked
            // gets no verdict on the restored one.
            let (checked_text, checked_key) = checked.checked.get(&bid2).cloned().unwrap_or((text.clone(), kept_key.clone()));
            speech_jobs::mark_checked_if_active(&p2, &pid2, &[bid2.clone()], &checked.failed, n, &checked_text, &checked_key)?;
            Ok(json!({ "kept": n }))
        });
        let (job_id, rx) = match st.jobs.enqueue_awaitable(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid_after)), job).await {
            Ok(v) => v,
            Err(e) => {
                if created_ref { if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &created_file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", format!("{e:?}; reference cleanup failed: {cleanup}")); } }
                return crate::app::enqueue_error(e);
            },
        };
        match rx.await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => {
                if created_ref { if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &created_file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", format!("{e:?}; reference cleanup failed: {cleanup}")); } }
                return refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e);
            }
            Ok(Err(e)) => {
                if created_ref { if let Err(cleanup) = remove_unreferenced_own_ref(&p_after, &pid_after, &created_file) { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", format!("{e:?}; reference cleanup failed: {cleanup}")); } }
                return refuse(StatusCode::BAD_REQUEST, "bad_ref", e);
            }
            Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", format!("the keep job {job_id} was lost")),
        }
        // the answer's `shown` fingerprints every block and forecasts every cue: it is blocking work, not a runtime worker's
        let (p4, pid4) = (p_after.clone(), pid_after.clone());
        let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
            let project = crate::speech::load(&p4.workspace, &pid4)?;
            Ok(shown(&p4, &project))
        }))
        .await);
        return match res {
            Ok(Ok(body)) => Json(body).into_response(),
            Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
            Err(r) => r,
        };
    }
    // the reference write is blocking work on the writer lock like any edit: a take encoded beside it must not hold a
    // runtime worker of this request, and neither must the answer's `shown` fingerprint and forecast
    let (p3, pid3, bid3, file3, text3) = (p_after.clone(), pid_after.clone(), bid_after.clone(), imported.file.clone(), imported.text.clone());
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        super::storage::edit_checked(&p3.workspace, &pid3, |project| {
            put_own_ref(project, &bid3, sp::OwnRef { file: file3.clone(), text: text3.clone(), whole })
                .map_err(|error| format!("{}: {error}", crate::app::PROJECT_CHANGED))
        })?;
        let project = crate::speech::load(&p3.workspace, &pid3)?;
        Ok(shown(&p3, &project))
    }))
    .await);
    match res {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_ref", e),
        Err(r) => r,
    }
}

/// What the slow part of a clip upload left: the clip in `refs/` and its text; with `keep`, also the samples and the block
/// and key from before the import, checked under the commit lock.
struct Imported {
    file: String,
    text: String,
    samples: Option<(Vec<f32>, u32)>,
    expected: Option<(sp::Block, String)>,
    created_ref: bool,
}

fn remove_unreferenced_own_ref(p: &SpeechPaths, pid: &str, file: &str) -> Result<(), String> {
    super::storage::with_writer(&p.workspace, pid, || {
        let project = crate::speech::load(&p.workspace, pid)?;
        if project.blocks().any(|block| block.own_ref.as_ref().is_some_and(|reference| reference.file == file)) {
            return Ok(());
        }
        let path = p.workspace.join(pid).join("refs").join(file);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    })
}

fn put_own_ref(project: &mut SpeechProject, bid: &str, reference: sp::OwnRef) -> Result<(), String> {
    let Some(block) = project.block_mut(bid) else {
        return Err(t!("speech-no-block", id = bid.to_string()));
    };
    block.own_ref = Some(reference);
    Ok(())
}

/// The imported recording kept as the block's own take: the recording's text becomes the block's text and the file is
/// written as the take whose key names that text, made active unless the block is pinned. The key is taken for the text and
/// reference the block will carry before it holds them, and the block is changed only after the take is written, so a failed
/// write leaves it as it was. `expected` and `expected_key` are the block and its key from before the import: a block
/// edited or voiced meanwhile is refused instead of overwritten.
fn keep_recording(p: &SpeechPaths, pid: &str, bid: &str, file: &str, text: &str, whole: bool, samples: &[f32], sr: u32, expected: &sp::Block, expected_key: &str) -> Result<(u32, sp::Block, String), String> {
    super::storage::edit_checked(&p.workspace, pid, |project| -> Result<(u32, sp::Block, String), String> {
        let found = project.blocks().find(|b| b.id == bid).cloned().ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        let current_key = speech_jobs::keys(p, project).remove(bid).unwrap_or_default();
        // the import took a while: a text, take or voice changed since it started is not this upload's to overwrite
        if found.text != expected.text || found.active != expected.active || current_key != expected_key {
            return Err(t!("speech-recording-edited"));
        }
        if found.pinned.is_some() {
            return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("speech-recording-edited")));
        }
        // the snapshot the rollback restores is the block exactly as the transaction found it, not a load from before
        let before = found.clone();
        // a recording no word was heard in would make the block silent and skipped by the export: it is refused whole
        if sp::says_nothing(text) {
            return Err(t!("speech-recording-no-text"));
        }
        let (voice_name, engine_name) = (project.voice_of(&found).unwrap_or_default(), project.engine_of(&found).to_string());
        let reference = sp::OwnRef { file: file.to_string(), text: text.to_string(), whole };
        let mut probe = found.clone();
        probe.text = text.to_string();
        probe.own_ref = Some(reference.clone());
        let key = speech_jobs::key_for_text(p, project, &probe, text);
        let n = found.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let name = kept_take_filename(bid, n, samples);
        let path = speech_jobs::takes_dir(p, pid).join(&name);
        speech_jobs::write_flac(samples, &path)?;
        let (fit_lead, fit_over) = speech_jobs::kept_fit(project, &found, samples.len() as f64 / sr as f64);
        let mut take = sp::Take::default();
        take.n = n;
        take.file = name;
        take.duration = samples.len() as f64 / sr as f64;
        take.key = key.clone();
        take.source = "own".into();
        take.created = sp::now();
        take.text = text.to_string();
        take.spoken = crate::text::markup::visible(text);
        take.inserted_silence = Some(0.0);
        take.inserted_silence_inner = Some(0.0);
        // the key names the block's direction: bringing this take's text back must not clear it
        take.direction = found.direction.clone();
        take.voice = voice_name;
        take.engine = engine_name;
        take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        take.fit_lead = fit_lead;
        take.fit_over = fit_over;
        // the recording sounds at the normal tempo: a fragment put into this take must not be slowed by another one
        take.native_speed = 1.0;
        let block = project.block_mut(bid).ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        block.text = text.to_string();
        block.own_ref = Some(reference);
        // the kept recording is new audio of a new text: an approval of the block was of other words and other sound
        block.review.clear();
        block.approved_take = None;
        block.approved_take_inferred = false;
        block.takes.push(take);
        Ok((n, before, key))
    })
}

/// Undo a kept recording whose mandatory check could not run: the block takes back the text, reference, takes and active
/// take it had, and the take's file goes with it, so an unchecked recording never stands as the block's sound. A script,
/// reference, selection or approval edited after the import is newer than the snapshot and stays.
fn undo_keep_recording(p: &SpeechPaths, pid: &str, bid: &str, n: u32, before: &sp::Block, text: &str, ref_file: &str, whole: bool) -> Result<(), String> {
    super::storage::with_writer(&p.workspace, pid, || {
        let mut project = crate::speech::load(&p.workspace, pid)?;
        let take_file = project.blocks().find(|block| block.id == bid).and_then(|block| block.takes.iter().find(|take| take.n == n)).map(|take| take.file.clone()).unwrap_or_else(|| format!("{bid}-{n}.flac"));
        // the state the rollback leaves, read immutably first so the key and the fallback's error are derived before the
        // block is borrowed mutably
        let (final_text, final_active, final_review, final_own_ref) = {
            let block = project.blocks().find(|b| b.id == bid).cloned().ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
            let untouched = block.takes.iter().any(|t| t.n == n && t.file == take_file && t.text == text)
                && block.text == text
                && block.own_ref.as_ref().is_some_and(|r| r.file == ref_file && r.text == text && r.whole == whole)
                && block.pinned == before.pinned
                && (block.active == before.active || (before.pinned.is_none() && block.active == Some(n)))
                && block.review.is_empty();
            let restored = before.active.filter(|old| block.takes.iter().any(|t| t.n == *old));
            let last = block.takes.iter().filter(|t| t.n != n).map(|t| t.n).max();
            let final_active = if untouched || block.active == Some(n) { restored.or(last) } else { block.active };
            let final_text = if block.text == text { before.text.clone() } else { block.text.clone() };
            let final_review = if block.review.is_empty() {
                if final_active == before.active { before.review.clone() } else { String::new() }
            } else if block.active == Some(n) {
                String::new()
            } else {
                block.review.clone()
            };
            let final_own_ref = if block.own_ref.as_ref().is_some_and(|r| r.file == ref_file && r.text == text && r.whole == whole) { before.own_ref.clone() } else { block.own_ref.clone() };
            (final_text, final_active, final_review, final_own_ref)
        };
        // the key and the block error of the state the rollback leaves: a fallback take whose saved check failed is not
        // left ready and exportable, while one that passed (or has no check) is left unmarked
        let error = {
            let mut probe = project.blocks().find(|b| b.id == bid).cloned().ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
            probe.takes.retain(|t| t.n != n);
            probe.text = final_text.clone();
            probe.own_ref = final_own_ref.clone();
            probe.active = final_active;
            let key = speech_jobs::key_for_text(p, &project, &probe, &probe.text);
            speech_jobs::error_for_active(&probe, &key)
        };
        let block = project.block_mut(bid).ok_or_else(|| t!("speech-no-block", id = bid.to_string()))?;
        block.takes.retain(|t| t.n != n);
        // a pin of the candidate cannot outlive it: the project would not validate with a take that is gone
        if block.pinned == Some(n) {
            block.pinned = None;
        }
        block.text = final_text;
        block.active = final_active;
        if final_review.is_empty() {
            block.approved_take = None;
            block.approved_take_inferred = false;
        } else if block.review.is_empty() && final_active == before.active {
            block.approved_take = before.approved_take.filter(|n| block.takes.iter().any(|take| take.n == *n));
            block.approved_take_inferred = block.approved_take.is_some() && before.approved_take_inferred;
        }
        block.review = final_review;
        block.own_ref = final_own_ref;
        block.error = error;
        crate::speech::save(&p.workspace, pid, &project)?;
        match std::fs::remove_file(speech_jobs::takes_dir(p, pid).join(&take_file)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    })
}

/// POST /projects/{pid}/export {format, chapter?, per_block?, part_minutes?, per_chapter?, stems?, allow_duration?, sample_rate?, bits?, kbps?} —
/// файл экспорта задачей.
pub async fn export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let opts = ExportOpts {
        format: body.get("format").and_then(Value::as_str).unwrap_or("wav").to_string(),
        chapter: body.get("chapter").and_then(Value::as_str).map(str::to_string),
        per_block: body.get("per_block").and_then(Value::as_bool).unwrap_or(false),
        part_minutes: body.get("part_minutes").and_then(Value::as_u64).map(|m| m.min(24 * 60) as u32),
        per_chapter: body.get("per_chapter").and_then(Value::as_bool).unwrap_or(false),
        stems: body.get("stems").and_then(Value::as_bool).unwrap_or(false),
        allow_duration: body.get("allow_duration").and_then(Value::as_bool).unwrap_or(false),
        allow_unvoiced: body.get("allow_unvoiced").and_then(Value::as_bool).unwrap_or(false),
        quality: crate::audio::media::Quality {
            rate: body.get("sample_rate").and_then(Value::as_u64).map(|r| r as u32),
            bits: body.get("bits").and_then(Value::as_u64).map(|b| b as u16),
            kbps: body.get("kbps").and_then(Value::as_u64).map(|k| k as u32),
        },
    };
    if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "bad_format", t!("media-bad-format", format = opts.format.clone()));
    }
    if let Err(e) = opts.quality.check(&opts.format) {
        return refuse(StatusCode::BAD_REQUEST, "bad_quality", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::export(&p, &pid2, &opts, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Export, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// A take as the window plays it: its voice effect, the clip's gain and fades over the kept part (`cut`, seconds), and
/// with `level` (target LUFS, peak ceiling, dual mono — a project's loudness preset) the kept part brought to the
/// loudness its exported file will have.
fn take_as_played(samples: Vec<f32>, sr: u32, fx: Option<&str>, mix: &sp::Mix, cut: Option<[f64; 2]>, level: Option<(f64, f64, bool)>) -> Result<Vec<f32>, String> {
    let mut done = match fx {
        Some(fx) => crate::voices::fx::apply(&samples, sr, fx)?,
        None => samples,
    };
    // the fades lie where the project's clip starts and ends in the file, so the window keeps seeking by the cut
    let [a, z] = cut.unwrap_or([0.0, f64::INFINITY]);
    let from = ((a * sr as f64) as usize).min(done.len());
    let to = ((z * sr as f64) as usize).clamp(from, done.len());
    mix.apply(&mut done[from..to], sr);
    if let Some((target, peak, dual_mono)) = level {
        // a take of silence has no loudness to bring anywhere: it plays as it is
        if let Err(e) = crate::audio::loudness::level(&mut done[from..to], sr, target, peak, dual_mono) {
            tracing::debug!("a take is played unlevelled: {e}");
        }
    }
    Ok(done)
}

#[cfg(test)]
mod take_tests {
    use super::*;

    #[test]
    fn an_own_reference_cannot_be_attached_to_a_deleted_block() {
        let mut project = sp::from_text("Book", "Old text.", "Narrator");
        let bid = project.chapters[0].blocks[0].id.clone();
        project.chapters[0].blocks.clear();
        let error = put_own_ref(
            &mut project,
            &bid,
            sp::OwnRef { file: "reference.wav".into(), text: "New text.".into(), whole: false },
        )
        .unwrap_err();
        assert_eq!(error, t!("speech-no-block", id = bid));
    }

    fn quiet_speech(sr: u32) -> Vec<f32> {
        (0..sr as usize * 3)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let env = if (t * 3.0) as u32 % 2 == 0 { 1.0 } else { 0.15 };
                0.02 * env * ((t * 220.0 * std::f32::consts::TAU).sin() * 0.6 + (t * 1330.0 * std::f32::consts::TAU).sin() * 0.3)
            })
            .collect()
    }

    /// The block and its key from before a kept recording's import, as `own_ref` takes them.
    fn expected_block(p: &SpeechPaths, pid: &str, bid: &str) -> (sp::Block, String) {
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap().clone();
        (block, speech_jobs::keys(&p, &project).remove(bid).unwrap_or_default())
    }

    #[test]
    fn recording_transcription_uses_the_block_language() {
        let mut project = sp::from_text("Book", "Bonjour.", "Voice");
        project.settings.lang = "en".into();
        project.chapters[0].blocks[0].lang = "fr".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        assert_eq!(own_ref_lang(&project, &bid), "fr");
    }

    #[test]
    fn different_recordings_of_equal_duration_get_distinct_take_files() {
        let first = vec![0.25f32; 24_000];
        let second = vec![-0.25f32; 24_000];
        assert_ne!(kept_take_filename("block", 1, &first), kept_take_filename("block", 1, &second));
    }

    #[test]
    fn failed_import_cleanup_removes_only_unreferenced_audio() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Book", "The line.", "Voice");
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let refs = p.workspace.join(pid).join("refs");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::write(refs.join("unused.wav"), b"audio").unwrap();
        remove_unreferenced_own_ref(&p, pid, "unused.wav").unwrap();
        assert!(!refs.join("unused.wav").exists());
        std::fs::write(refs.join("used.wav"), b"audio").unwrap();
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "used.wav".into(), ..Default::default() });
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        remove_unreferenced_own_ref(&p, pid, "used.wav").unwrap();
        assert!(refs.join("used.wav").exists(), "cleanup must retain references still used by a block");
    }

    /// A quiet take plays in the window as loud as the project's preset makes its export, and the model's own samples
    /// are what plays when no preset is asked for.
    #[test]
    fn a_quiet_take_plays_at_the_loudness_of_its_export() {
        let sr = 24_000;
        let raw = quiet_speech(sr);
        let flat = sp::Mix { gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        let before = crate::audio::loudness::integrated_lufs(&raw, sr).unwrap();
        assert!(before < -30.0, "the take is quiet: {before}");
        let as_is = take_as_played(raw.clone(), sr, None, &flat, None, None).unwrap();
        assert_eq!(as_is, raw);
        let (target, peak, _) = crate::speech::jobs::loudness("video").unwrap();
        let played = take_as_played(raw.clone(), sr, None, &flat, None, Some((target, peak, true))).unwrap();
        let mut exported = raw;
        crate::audio::loudness::level(&mut exported, sr, target, peak, true).unwrap();
        assert_eq!(played, exported, "the window plays what the export writes");
        let after = crate::audio::loudness::integrated_lufs(&played, sr).unwrap();
        assert!(after > before + 15.0, "{before} -> {after}");
    }

    /// Silence has nothing to level and plays as it is instead of failing the player.
    #[test]
    fn a_silent_take_plays_as_it_is() {
        let flat = sp::Mix { gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        let played = take_as_played(vec![0.0; 24_000], 24_000, None, &flat, None, Some((-14.0, -1.0, true))).unwrap();
        assert!(played.iter().all(|v| *v == 0.0));
    }

    /// A recording kept as a block's take is written, named for the text it now carries, and the block exports with it.
    #[test]
    fn a_kept_recording_stays_unexportable_until_its_check_commits() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.chapters[0].blocks[0].direction = "whisper".into();
        project.chapters[0].blocks[0].review = "approved".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        let take = block.takes.iter().find(|t| t.n == n).unwrap();
        assert_eq!(block.text, text);
        assert_eq!(block.own_ref.as_ref().map(|r| r.text.as_str()), Some(text));
        assert_eq!(take.source, "own");
        assert_eq!(take.text, text);
        assert_eq!(take.direction, "whisper", "the take keeps the direction its key names");
        assert!(block.review.is_empty(), "the kept recording of a new text is not approved");
        assert_eq!(take.key, speech_jobs::keys(&p, &project)[&bid], "the key names the text the block now has");
        assert_eq!(take.bytes, std::fs::metadata(speech_jobs::takes_dir(&p, pid).join(&take.file)).unwrap().len());
        assert_ne!(block.active, Some(n), "the unchecked take is not made active before QC commits");
        assert_ne!(sp::status(&project, block, &take.key), "ready", "an unchecked recording cannot become exportable after a restart");
        assert!(!speech_jobs::export_check(&p, pid, &project).is_empty(), "the unchecked recording must block export");
    }

    #[test]
    fn a_kept_recording_is_exportable_after_a_passing_check_is_committed() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Book", "The old text.", "Voice");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let text = "The recording says this.";
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &quiet_speech(24_000), 24_000, &expected, &expected_key).unwrap().0;
        let before = crate::speech::load(&p.workspace, pid).unwrap();
        assert!(!speech_jobs::export_check(&p, pid, &before).is_empty(), "the unchecked own take cannot export");

        crate::speech::edit(&p.workspace, pid, |project| {
            let block = project.block_mut(&bid).unwrap();
            let take = block.takes.iter_mut().find(|take| take.n == n).unwrap();
            take.qc = Some(crate::audio::qc::Check { text_checked: true, passed: true, heard: text.into(), ..Default::default() });
            block.active = Some(n);
        }).unwrap();
        let after = crate::speech::load(&p.workspace, pid).unwrap();
        let block = after.blocks().find(|block| block.id == bid).unwrap();
        let key = speech_jobs::keys(&p, &after)[&bid].clone();
        assert_eq!(sp::status(&after, block, &key), "ready");
        assert!(speech_jobs::export_check(&p, pid, &after).is_empty(), "the passing checked recording can export");
    }

    #[test]
    fn a_kept_recording_refuses_to_replace_a_pinned_block() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Book", "The old text.", "Voice");
        let bid = project.chapters[0].blocks[0].id.clone();
        project.chapters[0].blocks[0].takes.push(sp::Take { n: 1, key: "old".into(), ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        project.chapters[0].blocks[0].pinned = Some(1);
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let error = keep_recording(&p, pid, &bid, "rec.wav", "The new text.", false, &quiet_speech(24_000), 24_000, &expected, &expected_key).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        let after = crate::speech::load(&p.workspace, pid).unwrap();
        let block = after.blocks().find(|block| block.id == bid).unwrap();
        assert_eq!(block.text, expected.text);
        assert_eq!(block.active, expected.active);
        assert_eq!(block.pinned, expected.pinned);
        assert_eq!(block.takes.len(), expected.takes.len());
    }

    /// A kept recording whose mandatory check cannot run never stands as the block's sound: its take, text and reference
    /// go back to what the block had.
    #[test]
    fn a_kept_recording_whose_check_cannot_run_is_undone() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.chapters[0].blocks[0].review = "approved".into();
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        let file = kept_take_filename(&bid, n, &samples);
        assert!(speech_jobs::takes_dir(&p, pid).join(&file).exists());
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, before.text, "the text comes back");
        assert_eq!(block.own_ref, before.own_ref, "and so does the reference");
        assert_eq!(block.active, before.active);
        assert_eq!(block.review, "approved", "the approval of the audio that stays comes back");
        assert!(block.takes.iter().all(|t| t.n != n), "the unchecked take is gone");
        assert!(!speech_jobs::takes_dir(&p, pid).join(&file).exists(), "and so is its file");
    }

    /// A recording with no word the recogniser could read would leave the block with no text: it is refused whole.
    #[test]
    fn a_recording_without_heard_words_is_not_kept() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let e = keep_recording(&p, pid, &bid, "rec.wav", "", false, &samples, sr, &expected, &expected_key).unwrap_err();
        assert_eq!(e, t!("speech-recording-no-text"), "a recording no word was heard in is refused");
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.takes.len()), ("Старый текст.", 0), "nothing was kept");
    }

    /// An undo of a failed import removes only what the import installed: a script edited after it stays.
    #[test]
    fn an_undo_after_a_later_edit_removes_only_the_unchecked_take() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        crate::speech::edit(&p.workspace, pid, |fresh| {
            fresh.block_mut(&bid).unwrap().text = "Правка после загрузки.".into();
        }).unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, "Правка после загрузки.", "the later script stays");
        assert!(block.takes.iter().all(|t| t.n != n), "the unchecked take is gone");
    }

    /// Speech written with punctuation or markup around it is still speech: only a text with no spoken character is refused.
    #[test]
    fn a_recording_with_punctuation_or_markup_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        for text in ["Hello.", "-5", "[rate:0.8]Hello."] {
            let (expected, expected_key) = expected_block(&p, pid, &bid);
            let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
            assert!(n > 0, "the recording of {text} is kept");
        }
    }

    /// A window may pin the recording while its check runs: removing the failed take must not leave a dangling pin.
    #[test]
    fn an_undo_clears_a_pin_of_the_failed_take() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let before = project.blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "Новый текст записи.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        crate::speech::edit(&p.workspace, pid, |fresh| {
            fresh.block_mut(&bid).unwrap().pinned = Some(n);
        }).unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_ne!(block.pinned, Some(n), "a pin of the removed take is cleared");
        assert!(block.takes.iter().all(|t| t.n != n));
    }

    /// A recording longer than the block's cue is kept as it was made, marked as overflowing and named by the export
    /// instead of sliding the block after it silently.
    #[test]
    fn a_kept_recording_longer_than_its_cue_is_marked_as_over() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let mut next = project.chapters[0].blocks[0].clone();
        next.id = sp::new_id();
        next.text = "Дальше.".into();
        next.start = Some(2.5);
        next.end = Some(3.5);
        next.takes.clear();
        next.active = None;
        project.chapters[0].blocks[0].start = Some(0.0);
        project.chapters[0].blocks[0].end = Some(2.0);
        project.chapters[0].blocks.push(next);
        project.settings.timeline = true;
        project.settings.max_stretch = 1.1;
        project.settings.lead_into_silence = false;
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", "Новый текст записи.", false, &samples, sr, &expected, &expected_key).unwrap().0;
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        let take = block.takes.iter().find(|t| t.n == n).unwrap();
        assert!(take.fit_over, "three seconds do not fit a two second cue: {:?}", take.fit_lead);
        assert_eq!(take.duration, samples.len() as f64 / sr as f64, "the recording stays as it was made");
        assert_ne!(sp::status(&project, block, &take.key), "ready", "QC has not committed the recording yet");
    }

    /// The editor stays writable while a clip is extracted and recognised: an edit made meanwhile is not overwritten by the
    /// kept take, and the upload says so.
    #[test]
    fn a_kept_recording_refuses_a_block_edited_while_it_was_imported() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Book", "The cat sleeps.", "A");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        // another window edits the block while the clip is being extracted and recognised
        crate::speech::edit(&p.workspace, pid, |project| {
            project.block_mut(&bid).unwrap().text = "The dog sleeps.".into();
        })
        .unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let err = keep_recording(&p, pid, &bid, "rec.wav", "The cat sleeps.", false, &samples, sr, &expected, &expected_key).unwrap_err();
        assert_eq!(err, t!("speech-recording-edited"));
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, "The dog sleeps.", "the edit stays");
        assert!(block.takes.is_empty(), "no take was added");
        assert!(block.own_ref.is_none(), "no reference was stored");
    }

    /// Selecting another take while a clip is imported is not overwritten by the kept recording: the upload says so and
    /// the window's choice stays.
    #[test]
    fn a_kept_recording_refuses_another_take_selected_while_it_was_imported() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Book", "The cat sleeps.", "A");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let key = speech_jobs::keys(&p, &crate::speech::load(&p.workspace, pid).unwrap()).remove(&bid).unwrap_or_default();
        crate::speech::edit(&p.workspace, pid, |project| {
            let b = project.block_mut(&bid).unwrap();
            b.takes.push(sp::Take { n: 1, key: key.clone(), ..Default::default() });
            b.takes.push(sp::Take { n: 2, key: key.clone(), ..Default::default() });
            b.active = Some(1);
        }).unwrap();
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        // another window selects the other take while the clip is being extracted and recognised
        crate::speech::edit(&p.workspace, pid, |project| {
            project.block_mut(&bid).unwrap().active = Some(2);
        }).unwrap();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let err = keep_recording(&p, pid, &bid, "rec.wav", "The dog sleeps.", false, &samples, sr, &expected, &expected_key).unwrap_err();
        assert_eq!(err, t!("speech-recording-edited"));
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.active, Some(2), "the window's take choice stays");
        assert_eq!(block.takes.len(), 2, "no take was added");
        assert!(block.own_ref.is_none(), "no reference was stored");
    }

    /// A rollback whose previous active take was pruned meanwhile removes only the failed take: the pruned take is not
    /// restored, and the block is left unvoiced rather than dangling or approved.
    #[test]
    fn an_undo_whose_previous_take_was_pruned_removes_only_the_failed_take() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Book", "The cat sleeps.", "A");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let key = speech_jobs::keys(&p, &crate::speech::load(&p.workspace, pid).unwrap()).remove(&bid).unwrap_or_default();
        crate::speech::edit(&p.workspace, pid, |project| {
            let b = project.block_mut(&bid).unwrap();
            b.takes.push(sp::Take { n: 1, key: key.clone(), ..Default::default() });
            b.active = Some(1);
        }).unwrap();
        let before = crate::speech::load(&p.workspace, pid).unwrap().blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "The dog sleeps.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        // a whole-project save pruned the old, now-inactive take while the recording was checked
        crate::speech::edit(&p.workspace, pid, |project| {
            let block = project.block_mut(&bid).unwrap();
            block.takes.retain(|t| t.n != 1);
            block.active = None;
        }).unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, before.text, "the text comes back");
        assert_eq!(block.own_ref, before.own_ref, "and so does the reference");
        assert!(block.takes.iter().all(|t| t.n != n), "the unchecked take is gone");
        assert!(block.active.is_none(), "the pruned take is not restored: the block is left unvoiced, not dangling");
        assert!(block.review.is_empty(), "an approval of audio that is gone is not restored");
    }

    /// A fallback take selected while undoing a kept recording re-derives the block's status: a fallback whose saved check
    /// failed is not left ready and exportable.
    #[test]
    fn a_fallback_take_that_failed_its_check_is_not_left_ready() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Book", "The cat sleeps.", "A");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let key = speech_jobs::keys(&p, &crate::speech::load(&p.workspace, pid).unwrap()).remove(&bid).unwrap_or_default();
        // take 1 is the active one before the import; take 2 is a same-key survivor that failed its check
        crate::speech::edit(&p.workspace, pid, |project| {
            let b = project.block_mut(&bid).unwrap();
            b.takes.push(sp::Take { n: 1, key: key.clone(), ..Default::default() });
            b.takes.push(sp::Take { n: 2, key: key.clone(), qc: Some(crate::audio::qc::Check { text_checked: true, passed: false, ..Default::default() }), ..Default::default() });
            b.active = Some(1);
        }).unwrap();
        let before = crate::speech::load(&p.workspace, pid).unwrap().blocks().find(|b| b.id == bid).unwrap().clone();
        let sr = 24_000;
        let samples = quiet_speech(sr);
        let text = "The dog sleeps.";
        let (expected, expected_key) = expected_block(&p, pid, &bid);
        let n = keep_recording(&p, pid, &bid, "rec.wav", text, false, &samples, sr, &expected, &expected_key).unwrap().0;
        // the old active take was pruned while the recording was checked
        crate::speech::edit(&p.workspace, pid, |project| {
            let block = project.block_mut(&bid).unwrap();
            block.takes.retain(|t| t.n != 1);
            block.active = Some(2);
        }).unwrap();
        undo_keep_recording(&p, pid, &bid, n, &before, text, "rec.wav", false).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.active, Some(2), "the surviving take becomes the fallback");
        assert!(block.error.is_some(), "the failed fallback is not left ready");
        assert_eq!(sp::status(&project, block, &speech_jobs::keys(&p, &project)[&bid]), "failed", "a failed fallback reads failed, not ready or exportable");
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
        let card = summary(&p, &p.workspace.join(pid), &std::cell::OnceCell::new()).unwrap();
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
        let card = summary(&p, &p.workspace.join(pid), &std::cell::OnceCell::new()).expect("the project stays in the list");
        assert_eq!((card["blocks"].clone(), card["name"].clone()), (json!(1), json!("P")));
        let error = card["dictionary_error"].as_str().expect("the card names the unreadable dictionary");
        assert!(error.contains("dictionary.json"), "{error}");
    }
}

pub async fn take_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = st.workspace.join(&pid).join("takes").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    let fx = q.get("fx").filter(|f| !f.is_empty()).cloned();
    if let Some(fx) = fx.as_ref().filter(|fx| !crate::voices::fx::KINDS.contains(&fx.as_str())) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("fx {fx}"));
    }
    let number = |key: &str| -> Result<Option<f64>, String> {
        q.get(key).filter(|v| !v.is_empty()).map(|v| v.parse::<f64>().map_err(|_| format!("{key} {v}"))).transpose()
    };
    let parsed = (|| -> Result<(sp::Mix, Option<[f64; 2]>), String> {
        let mix = sp::Mix { gain_db: number("gain")?.unwrap_or(0.0), fade_in: number("fin")?.unwrap_or(0.0), fade_out: number("fout")?.unwrap_or(0.0) };
        let cut = match (number("a")?, number("z")?) {
            (Some(a), Some(z)) if z > a => Some([a, z]),
            (None, None) => None,
            _ => return Err("a and z come together, a before z".into()),
        };
        Ok((mix, cut))
    })();
    let (mix, cut) = match parsed {
        Ok(found) => found,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
    };
    if !sp::Mix::GAIN_DB.contains(&mix.gain_db) || mix.fade_in < 0.0 || mix.fade_out < 0.0 {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("gain {} fades {} {}", mix.gain_db, mix.fade_in, mix.fade_out));
    }
    // `level`: the project's loudness preset, so a take sounds in the window as loud as its exported file will; the
    // take's own file stays as the model made it
    let level = match q.get("level").filter(|l| !l.is_empty()) {
        None => None,
        Some(preset) => match crate::speech::jobs::loudness(preset) {
            Some((target, peak, _)) => Some((target, peak, preset != "acx")),
            None => return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("level {preset}")),
        },
    };
    if fx.is_none() && mix.is_flat() && level.is_none() {
        return crate::app::serve_file_range(&path, req, None).await;
    }
    let rendered = joined(
        tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, String> {
            let dir = path.parent().unwrap_or(Path::new(".")).join(".fx");
            let recipe = match level {
                Some(level) => format!("{fx:?} {mix:?} {cut:?} {level:?}"),
                None => format!("{fx:?} {mix:?} {cut:?}"),
            };
            let out = dir.join(format!("{file}.{}.wav", &blake3::hash(recipe.as_bytes()).to_hex()[..16]));
            let fresh = |o: &Path| std::fs::metadata(o).and_then(|m| m.modified()).ok() >= std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if out.is_file() && fresh(&out) {
                return Ok(out);
            }
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let tmp = tempfile::Builder::new().prefix("take-fx-").tempdir().map_err(|e| e.to_string())?;
            let wav = tmp.path().join("take.wav");
            crate::audio::media::extract_audio(&path, &wav, crate::speech::jobs::SR, 1)?;
            let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
            let done = take_as_played(samples, sr, fx.as_deref(), &mix, cut, level)?;
            let part = out.with_extension("wav.part");
            crate::audio::wavio::write_mono_f32(&part, &done, sr)?;
            std::fs::rename(&part, &out).map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(out)
        })
        .await,
    );
    match rendered {
        Ok(Ok(out)) => crate::app::serve_file_range(&out, req, None).await,
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "fx_failed", e),
        Err(r) => r,
    }
}

/// Peaks per second of a take's waveform for the track editor.
const PEAKS_PER_SECOND: u32 = 25;

pub async fn take_peaks(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    peaks_of(st.workspace.join(&pid).join("takes").join(&file)).await
}

/// GET /projects/{pid}/media/{file}/peaks — a track clip's sound as the track editor draws it, as a take's.
pub async fn media_peaks(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    peaks_of(crate::speech::tracks::media_dir(&st.workspace, &pid).join(&file)).await
}

/// GET /projects/{pid}/media/{file} — a track clip's sound file, to listen to.
pub async fn media_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = crate::speech::tracks::media_dir(&st.workspace, &pid).join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, None).await
}

/// A sound's waveform as `PEAKS_PER_SECOND` peaks a second (the loudest sample of each slice, 0..1, not scaled, so
/// sounds compare), kept beside it in `.fx`.
async fn peaks_of(path: std::path::PathBuf) -> Response {
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", path.display().to_string());
    }
    let made = joined(
        tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let out = path.parent().unwrap_or(Path::new(".")).join(".fx").join(format!("{name}.peaks.json"));
            let fresh = std::fs::metadata(&out).and_then(|m| m.modified()).ok() >= std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if out.is_file() && fresh {
                let text = std::fs::read_to_string(&out).map_err(|e| format!("{}: {e}", out.display()))?;
                return serde_json::from_str(&text).map_err(|e| format!("{}: {e}", out.display()));
            }
            let tmp = tempfile::Builder::new().prefix("peaks-").tempdir().map_err(|e| e.to_string())?;
            let wav = tmp.path().join("sound.wav");
            crate::audio::media::extract_audio(&path, &wav, crate::speech::jobs::SR, 1)?;
            let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
            let slice = (sr / PEAKS_PER_SECOND).max(1) as usize;
            let peaks: Vec<f32> = samples.chunks(slice).map(|c| (c.iter().fold(0.0f32, |m, v| m.max(v.abs())).min(1.0) * 1000.0).round() / 1000.0).collect();
            let body = json!({ "secs": samples.len() as f64 / sr as f64, "per_second": PEAKS_PER_SECOND, "peaks": peaks });
            std::fs::create_dir_all(out.parent().unwrap_or(Path::new("."))).map_err(|e| format!("{}: {e}", out.display()))?;
            std::fs::write(&out, body.to_string()).map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(body)
        })
        .await,
    );
    match made {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "peaks_failed", e),
        Err(r) => r,
    }
}

#[derive(serde::Deserialize)]
pub struct TrackImport {
    paths: Vec<String>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    at: Option<f64>,
}

/// POST /projects/{pid}/tracks/import {paths, track?, name?, at?} — sound files and folders of this computer onto a
/// track: copied into the project's `media/`, one after another from `at` (by default after the track's last clip), on
/// the track `track` or a new one named `name` (by default after the folder or the first file).
pub async fn tracks_import(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<TrackImport>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let given: Vec<std::path::PathBuf> = body.paths.iter().map(std::path::PathBuf::from).collect();
        let files = crate::speech::tracks::expand(&given)?;
        let name = body.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| given.first().and_then(|g| if g.is_dir() { g.file_name() } else { g.file_stem() }).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        place_files(&p, &pid, &files, body.track.as_deref(), &name, body.at)
    }))
    .await);
    project_answer(res)
}

/// POST /projects/{pid}/tracks/upload (multipart: file…, track?, name?, at?) — the window's sound files onto a track,
/// as `tracks/import` lays them.
pub async fn tracks_upload(State(st): State<AppState>, AxPath(pid): AxPath<String>, mut multipart: axum::extract::Multipart) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let tmp = match tempfile::Builder::new().prefix("tracks-upload-").tempdir() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "upload_failed", e.to_string()),
    };
    let (mut files, mut track, mut name, mut at) = (Vec::new(), None, String::new(), None);
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name().unwrap_or("") {
            "file" => {
                let original = field.file_name().map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string()).unwrap_or_else(|| "sound.wav".into());
                let bytes = match field.bytes().await {
                    Ok(b) => b,
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                };
                let dir = tmp.path().join(files.len().to_string());
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(&original), &bytes)) {
                    return refuse(StatusCode::INTERNAL_SERVER_ERROR, "upload_failed", e.to_string());
                }
                files.push(dir.join(&original));
            }
            "track" => track = Some(field.text().await.unwrap_or_default()).filter(|t| !t.is_empty()),
            "name" => name = field.text().await.unwrap_or_default(),
            "at" => at = field.text().await.ok().and_then(|t| t.parse::<f64>().ok()),
            _ => {}
        }
    }
    if files.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_file", t!("tracks-no-files"));
    }
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let _keep = tmp;
        let files = crate::speech::tracks::expand(&files)?;
        let name = if name.trim().is_empty() { files.first().and_then(|f| f.file_stem()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { name };
        place_files(&p, &pid, &files, track.as_deref(), &name, at)
    }))
    .await);
    project_answer(res)
}

/// GET /music/studios — the music studios of this computer, whether each answers now, and the form of its song.
pub async fn music_studios() -> Response {
    match joined(tokio::task::spawn_blocking(crate::integrations::music_studios::list).await) {
        Ok(Ok(list)) => Json(json!({ "studios": list })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "music_failed", e),
        Err(r) => r,
    }
}

#[derive(serde::Deserialize)]
pub struct TrackMusic {
    studio: String,
    #[serde(default)]
    values: serde_json::Map<String, Value>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    at: Option<f64>,
}

/// POST /projects/{pid}/tracks/music {studio, values, track?, name?, at?} — music of the book or play made in a music
/// studio (the form of its song from /music/studios) as a job: the song stays in the studio's library, its audio comes
/// into the project's media as a clip on the track `track` or a new one, at `at` (by default after its last clip).
pub async fn tracks_music(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<TrackMusic>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let Some(studio) = crate::integrations::music_studios::studio(&body.studio) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", t!("music-unknown", studio = body.studio.clone()));
    };
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: crate::jobs::JobFn = Box::new(move |progress: crate::jobs::ProgressFn| {
        let step = |msg: String, pct: i64| progress(json!({ "type": "progress", "stage": "music", "msg": msg, "pct": pct }));
        step(t!("music-asking", studio = studio.name), 5);
        let songs = crate::integrations::music_studios::make_song(studio, &body.values, &|said| step(t!("music-making", studio = studio.name, detail = said), 40), &jobs::check_cancelled)?;
        step(t!("music-placing"), 95);
        let files: Vec<std::path::PathBuf> = songs.iter().map(|(audio, _, _)| audio.clone()).collect();
        let mut clips = crate::speech::tracks::clips_of(&p.workspace, &pid2, &files, body.at.unwrap_or(0.0))?;
        for (clip, (_, song, title)) in clips.iter_mut().zip(&songs) {
            clip.label = title.clone();
            clip.source = Some(json!({ "studio": studio.id, "song": song, "values": body.values }));
        }
        let name = body.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| t!("music-track"));
        let track = crate::speech::edit(&p.workspace, &pid2, |project| crate::speech::tracks::place(project, body.track.as_deref(), &name, clips, body.at))??;
        Ok(json!({ "track": track, "songs": songs.iter().map(|(_, song, title)| json!({ "song": song, "title": title })).collect::<Vec<_>>() }))
    });
    match st.jobs.enqueue(crate::jobs::JobMeta::new(crate::jobs::JobKind::Music, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

fn place_files(p: &SpeechPaths, pid: &str, files: &[std::path::PathBuf], track: Option<&str>, name: &str, at: Option<f64>) -> Result<Value, String> {
    crate::speech::load(&p.workspace, pid)?;
    let clips = crate::speech::tracks::clips_of(&p.workspace, pid, files, at.unwrap_or(0.0))?;
    let project = crate::speech::edit(&p.workspace, pid, |project| crate::speech::tracks::place(project, track, name, clips, at).map(|_| project.clone()))??;
    Ok(shown(p, &project))
}

fn project_answer(res: Result<Result<Value, String>, Response>) -> Response {
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_tracks", e),
        Err(r) => r,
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

/// GET /projects/{pid}/exports/{file} — файл экспорта (скачивание).
pub async fn export_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    let path = st.workspace.join(&pid).join("exports").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, Some(file)).await
}

/// POST /projects/{pid}/save-export {file, path} — копия файла экспорта туда, куда сказали (агент, «Сохранить как»).
pub async fn save_export(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    let file = body.get("file").and_then(Value::as_str).unwrap_or("").to_string();
    let target = body.get("path").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    if !sp::is_pid(&pid) || !safe_file(&file) || target.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "file and path are needed");
    }
    let src = st.workspace.join(&pid).join("exports").join(&file);
    let mut dst = std::path::PathBuf::from(&target);
    if dst.is_dir() {
        dst = dst.join(&file);
    }
    match std::fs::copy(&src, &dst) {
        Ok(bytes) => Json(json!({ "path": dst.to_string_lossy(), "bytes": bytes })).into_response(),
        Err(e) => refuse(StatusCode::BAD_REQUEST, "save_failed", format!("{} -> {}: {e}", src.display(), dst.display())),
    }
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

/// POST /projects/from-subtitles (multipart `file`, `name`) — проект по таймкодам из SRT, VTT или ASS.
pub async fn from_subtitles(State(st): State<AppState>, mut multipart: axum::extract::Multipart) -> Response {
    let (mut name, mut file): (String, Option<(String, Vec<u8>)>) = (String::new(), None);
    while let Ok(Some(field)) = multipart.next_field().await {
        let field_name = field.name().unwrap_or("").to_string();
        let file_name = field.file_name().map(str::to_string);
        let data = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        if field_name == "name" {
            name = String::from_utf8_lossy(&data).trim().to_string();
        } else {
            file = Some((file_name.unwrap_or_else(|| "subtitles.srt".into()), data.to_vec()));
        }
    }
    let Some((file_name, bytes)) = file else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file") };
    let ext = Path::new(&file_name).extension().and_then(|e| e.to_str()).unwrap_or("srt").to_ascii_lowercase();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let cues = crate::text::subimport::parse(&text, &ext);
    if cues.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "speech-subs-empty", t!("speech-subs-empty", name = file_name));
    }
    let title = if name.is_empty() { Path::new(&file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("subtitles").to_string() } else { name };
    let p = paths(&st);
    let done = joined(
        tokio::task::spawn_blocking(move || -> Result<(String, Value), String> {
            let project = sp::from_cues(&title, &cues, &t!("speech-narrator"));
            let pid = sp::new_id();
            crate::speech::save(&p.workspace, &pid, &project)?;
            Ok((pid, shown(&p, &project)))
        })
        .await,
    );
    match done {
        Ok(Ok((pid, project))) => Json(json!({ "project_id": pid, "project": project })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_request", e),
        Err(r) => r,
    }
}

fn import_dir(st: &AppState, id: &str) -> std::path::PathBuf {
    st.workspace.join(".imports").join(id)
}

fn book_operation(st: &AppState, headers: &HeaderMap) -> Result<BookOperation, Response> {
    let id = match headers.get("x-book-import-id") {
        Some(value) => Some(value.to_str().ok().and_then(|s| uuid::Uuid::parse_str(s).ok())
            .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid x-book-import-id"))?),
        None => None,
    };
    st.book_operations.start(id)
        .ok_or_else(|| refuse(StatusCode::CONFLICT, "book-import-active", t!("book-import-active")))
}

pub async fn cancel_book_import(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    let Ok(id) = uuid::Uuid::parse_str(&id) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "invalid book import id");
    };
    match st.book_operations.cancel(id) {
        Cancel::Accepted => Json(json!({ "cancelled": true })).into_response(),
        Cancel::Missing => refuse(StatusCode::NOT_FOUND, "book-import-missing", t!("book-import-missing")),
        Cancel::Committing => refuse(StatusCode::CONFLICT, "book-import-committing", t!("book-import-committing")),
    }
}

/// POST /books/preview (multipart `file`) — разобрать книгу и показать структуру до синтеза: главы с длиной,
/// началом текста, оценкой длительности и пометкой «пропустить» (обложка, титул, оглавление).
pub async fn book_preview(State(st): State<AppState>, headers: HeaderMap, mut multipart: axum::extract::Multipart) -> Response {
    let operation = match book_operation(&st, &headers) {
        Ok(operation) => operation,
        Err(response) => return response,
    };
    let mut got = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        if field.name() != Some("file") {
            continue;
        }
        let Some(name) = field.file_name().map(str::to_owned) else {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "missing book filename");
        };
        if got.is_some() {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", "expected one book file");
        }
        match field.bytes().await {
            Ok(bytes) => got = Some((name, bytes)),
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    }
    let Some((name, bytes)) = got else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file") };
    let id = sp::new_id();
    let dir = import_dir(&st, &id);
    let done = joined(
        tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let book = crate::speech::book_import::parse_with_cancel(&name, &bytes, &|| operation.check())?;
            let lang = book.lang.split(['-', '_']).next().unwrap_or("").to_lowercase();
            let cps = dub_core::fit::table_cps(if lang.is_empty() { "ru" } else { &lang });
            let chapters: Vec<Value> = book
                .chapters
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let chars = c.text.chars().count();
                    json!({ "index": i, "title": c.title, "chars": chars, "est_secs": dub_core::fit::estimate(&c.text, cps), "head": c.text.chars().take(240).collect::<String>(), "skip": c.skip })
                })
                .collect();
            let names: Vec<Value> = crate::speech::book_import::names(&book.chapters, 3, 40).into_iter().map(|(name, n)| json!({ "name": name, "count": n })).collect();
            let stored = serde_json::to_vec(&book).map_err(|e| e.to_string())?;
            operation.commit()?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            if let Some((cover, mime)) = &book.cover {
                let ext = if mime.contains("png") { "png" } else { "jpg" };
                std::fs::write(dir.join(format!("cover.{ext}")), cover).map_err(|e| e.to_string())?;
            }
            std::fs::write(dir.join("book.json"), stored).map_err(|e| e.to_string())?;
            Ok(json!({ "id": id, "title": book.title, "author": book.author, "lang": lang, "cover": book.cover.is_some(), "chapters": chapters, "removed": book.removed, "names": names }))
        })
        .await,
    );
    match done {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "book-refused", e),
        Err(r) => r,
    }
}

/// GET /books/{id}/chapters/{index} — полный текст главы для правки в предпросмотре.
pub async fn book_chapter(State(st): State<AppState>, AxPath((id, index)): AxPath<(String, usize)>) -> Response {
    if !sp::is_pid(&id) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", id);
    }
    let path = import_dir(&st, &id).join("book.json");
    let chapter = joined(tokio::task::spawn_blocking(move || {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let book = decode_book(&path, &bytes)?;
        Ok::<_, String>(book.chapters.into_iter().nth(index))
    }).await);
    match chapter {
        Ok(Ok(Some(c))) => Json(json!({ "title": c.title, "text": c.text })).into_response(),
        Ok(Ok(None)) => refuse(StatusCode::NOT_FOUND, "no_chapter", format!("{id}/{index}")),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "book-refused", e),
        Err(r) => r,
    }
}

fn read_book(path: &Path) -> Result<super::book_import::Book, String> {
    let stored = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    decode_book(path, &stored)
}

fn decode_book(path: &Path, stored: &[u8]) -> Result<super::book_import::Book, String> {
    serde_json::from_slice(stored).map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(serde::Deserialize)]
pub struct BookChoice {
    index: usize,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct FromBook {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    voice: Option<String>,
    chapters: Vec<BookChoice>,
    /// The book's names go into the project's dictionary as rules to check, so their stress can be set.
    #[serde(default)]
    names: Vec<String>,
    /// Direct speech (a dialogue dash, quotations) apart from the author's words, under its own speaker.
    #[serde(default)]
    dialogue: bool,
    /// A project to rebuild from the edited book instead of making a new one: unchanged paragraphs keep their blocks.
    #[serde(default)]
    into: Option<String>,
    /// With `into`: only count what the rebuild keeps, adds and drops.
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    summary_only: bool,
}

fn selected_book_chapters(book: super::book_import::Book, chosen: Vec<BookChoice>) -> Result<Vec<super::book_rebuild::NewChapter>, String> {
    let mut seen = HashSet::new();
    let mut selected = Vec::with_capacity(chosen.len());
    let mut chapters = book.chapters.into_iter().map(Some).collect::<Vec<_>>();
    for choice in chosen {
        if !seen.insert(choice.index) {
            return Err(t!("book-invalid-selection"));
        }
        let chapter = chapters.get_mut(choice.index).and_then(Option::take)
            .ok_or_else(|| t!("book-invalid-selection"))?;
        selected.push(super::book_rebuild::NewChapter {
            title: choice.title.unwrap_or(chapter.title),
            text: choice.text.unwrap_or(chapter.text),
        });
    }
    Ok(selected)
}

fn add_book_names(project: &mut SpeechProject, names: &[String]) {
    for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if !project.dictionary.iter().any(|e| e.find == name) {
            project.dictionary.push(crate::text::pron_dict::Entry { id: crate::text::pron_dict::new_id(), find: name.to_string(), say: name.to_string(), note: t!("book-name-note"), source: "book".into(), ..Default::default() });
        }
    }
}

fn clear_book_preview(path: &Path) {
    if let Err(error) = std::fs::remove_dir_all(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "could not remove a completed book preview");
        }
    }
}

/// POST /projects/from-book — проект из выбранных глав (с правками окна): глава книги — глава проекта.
pub async fn from_book(State(st): State<AppState>, headers: HeaderMap, Json(req): Json<FromBook>) -> Response {
    if !sp::is_pid(&req.id) || req.chapters.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "id and chapters are needed");
    }
    if req.into.as_deref().is_some_and(|pid| !sp::is_pid(pid)) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "into is a project id");
    }
    let operation = match book_operation(&st, &headers) {
        Ok(operation) => operation,
        Err(response) => return response,
    };
    let src = import_dir(&st, &req.id);
    let p = paths(&st);
    let done = joined(
        tokio::task::spawn_blocking(move || -> Result<Value, String> {
            operation.check()?;
            let book = read_book(&src.join("book.json"))?;
            let (title, author, lang) = (book.title.clone(), book.author.clone(), book.lang.clone());
            let chapters = selected_book_chapters(book, req.chapters)?;
            let narrator = t!("speech-narrator");
            let lines = t!("speech-lines");
            if let Some(pid) = &req.into {
                if req.dry_run {
                    let old = crate::speech::load(&p.workspace, pid)?;
                    let (_, stats) = crate::speech::book_rebuild::rebuild_with_cancel(
                        &old, &chapters, &narrator, req.dialogue.then_some(lines.as_str()), &|| operation.check(),
                    )?;
                    operation.check()?;
                    if stats.kept + stats.added == 0 {
                        return Err(t!("book-no-spoken-text"));
                    }
                    return Ok(json!({ "project_id": pid, "stats": stats }));
                }
                // the rebuild reads the stored project and writes it back: one read-modify-write under the shared project
                // lock, as the window's autosave and the dictionary route, so a save made meanwhile is not undone
                let (backup, rebuilt, stats) = super::storage::edit_checked(&p.workspace, pid, |stored| -> Result<(std::path::PathBuf, SpeechProject, Value), String> {
                    let old = stored.clone();
                    let (mut project, stats) = crate::speech::book_rebuild::rebuild_with_cancel(
                        &old, &chapters, &narrator, req.dialogue.then_some(lines.as_str()), &|| operation.check(),
                    )?;
                    if stats.kept + stats.added == 0 {
                        return Err(t!("book-no-spoken-text"));
                    }
                    operation.commit()?;
                    let backups = p.workspace.join(pid).join("backups");
                    std::fs::create_dir_all(&backups).map_err(|e| format!("{}: {e}", backups.display()))?;
                    let backup = backups.join(format!("project-{}-{}.json", sp::now(), sp::new_id()));
                    std::fs::write(&backup, serde_json::to_vec_pretty(&old).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", backup.display()))?;
                    add_book_names(&mut project, &req.names);
                    *stored = project.clone();
                    let stats = serde_json::to_value(&stats).map_err(|e| e.to_string())?;
                    Ok((backup, project, stats))
                })?;
                clear_book_preview(&src);
                let mut answer = json!({ "project_id": pid, "stats": stats, "backup": backup.to_string_lossy() });
                if !req.summary_only {
                    answer["project"] = shown(&p, &rebuilt);
                }
                return Ok(answer);
            }
            let mut project = sp::SpeechProject { name: req.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| title.clone()), created: sp::now(), ..Default::default() };
            project.settings.voice = req.voice.clone();
            let lang = lang.split(['-', '_']).next().unwrap_or("").to_lowercase();
            if crate::engines::get(&project.settings.engine).is_some_and(|e| e.languages.contains(&lang.as_str())) {
                project.settings.lang = lang;
            }
            for chapter in chapters {
                operation.check()?;
                let blocks = sp::blocks_of(&chapter.text, &narrator, req.dialogue.then_some(lines.as_str()));
                project.chapters.push(sp::Chapter { id: sp::new_id(), title: chapter.title, blocks });
            }
            if project.chapters.iter().all(|c| c.blocks.is_empty()) {
                return Err(t!("book-no-spoken-text"));
            }
            operation.commit()?;
            let pid = sp::new_id();
            let cover = ["cover.jpg", "cover.png"].into_iter().find(|f| src.join(f).is_file());
            if let Some(f) = cover {
                let dst = p.workspace.join(&pid);
                std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
                std::fs::copy(src.join(f), dst.join(f)).map_err(|e| e.to_string())?;
            }
            project.book = Some(sp::BookMeta { title, author, cover: cover.map(str::to_string) });
            add_book_names(&mut project, &req.names);
            crate::speech::save(&p.workspace, &pid, &project)?;
            clear_book_preview(&src);
            let mut answer = json!({ "project_id": pid });
            if !req.summary_only {
                answer["project"] = shown(&p, &project);
            }
            Ok(answer)
        })
        .await,
    );
    match done {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "book-refused", e),
        Err(r) => r,
    }
}

fn export_path(st: &AppState, pid: &str, file: &str) -> Option<std::path::PathBuf> {
    (sp::is_pid(pid) && safe_file(file)).then(|| st.workspace.join(pid).join("exports").join(file)).filter(|p| p.is_file())
}

/// GET /projects/{pid}/exports — файлы экспорта проекта: имя, размер, время; новые сверху.
pub async fn exports_list(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let dir = st.workspace.join(&pid).join("exports");
    let mut files: Vec<Value> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
                    Some(json!({ "file": e.file_name().to_string_lossy(), "bytes": meta.len(), "mtime": mtime }))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b["mtime"].as_u64().cmp(&a["mtime"].as_u64()));
    Json(json!({ "files": files, "dir": dir.to_string_lossy() })).into_response()
}

/// GET /renders — the audio files built for every Speech project, newest first, with whether a recipe is beside each.
pub async fn renders(State(st): State<AppState>) -> Response {
    let workspace = st.workspace.clone();
    let res = joined(tokio::task::spawn_blocking(move || {
        let mut out: Vec<Value> = Vec::new();
        for entry in std::fs::read_dir(&workspace).into_iter().flatten().flatten() {
            let pid = entry.file_name().to_string_lossy().into_owned();
            let exports = entry.path().join("exports");
            let Ok(listing) = std::fs::read_dir(&exports) else { continue };
            // only the project's kind and name are needed: a book's whole project is not parsed for them
            #[derive(serde::Deserialize)]
            struct Head {
                kind: String,
                #[serde(default)]
                name: String,
            }
            let Some(project) = std::fs::read(crate::speech::project_path(&workspace, &pid)).ok().and_then(|b| serde_json::from_slice::<Head>(&b).ok()).filter(|h| h.kind == sp::KIND) else { continue };
            for file in listing.flatten() {
                let path = file.path();
                let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else { continue };
                if !path.is_file() || !crate::audio::media::EXPORT_FORMATS.contains(&ext.as_str()) {
                    continue;
                }
                let Ok(meta) = file.metadata() else { continue };
                let mtime = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                let name = file.file_name().to_string_lossy().into_owned();
                let recipe = path.with_file_name(format!("{name}.recipe.json"));
                out.push(json!({
                    "pid": pid, "project": project.name, "file": name, "bytes": meta.len(), "mtime": mtime,
                    "recipe": recipe.is_file().then(|| recipe.file_name().map(|n| n.to_string_lossy().into_owned())).flatten(),
                }));
            }
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["mtime"].as_u64().unwrap_or(0)));
        out
    })
    .await);
    match res {
        Ok(v) => Json(json!({ "renders": v })).into_response(),
        Err(r) => r,
    }
}

/// POST /projects/{pid}/exports/{file}/reveal — показать файл в проводнике.
pub async fn export_reveal(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    match export_path(&st, &pid, &file) {
        Some(p) => match crate::app::reveal_in_explorer(&p) {
            Ok(()) => Json(json!({ "ok": true })).into_response(),
            Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "io", format!("{}: {e}", p.display())),
        },
        None => refuse(StatusCode::NOT_FOUND, "no_file", file),
    }
}

/// POST /projects/{pid}/exports/{file}/save-as — системный диалог «Сохранить как» и копия туда; отмена — `{path: null}`.
pub async fn export_save_as(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>) -> Response {
    let Some(src) = export_path(&st, &pid, &file) else { return refuse(StatusCode::NOT_FOUND, "no_file", file) };
    let ext = Path::new(&file).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
    let name = file.clone();
    let start_dir = src.parent().map(Path::to_path_buf);
    let picked = tokio::task::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title(t!("export-save-as")).set_file_name(&name);
        if let Some(dir) = start_dir { dialog = dialog.set_directory(dir); }
        if !ext.is_empty() {
            dialog = dialog.add_filter(ext.to_uppercase(), &[ext.as_str()]);
        }
        dialog.save_file()
    })
    .await
    .ok()
    .flatten();
    let Some(dst) = picked else { return Json(json!({ "path": null })).into_response() };
    match std::fs::copy(&src, &dst) {
        Ok(bytes) => Json(json!({ "path": dst.to_string_lossy(), "bytes": bytes })).into_response(),
        Err(e) => refuse(StatusCode::BAD_REQUEST, "save_failed", format!("{} -> {}: {e}", src.display(), dst.display())),
    }
}

/// POST /projects/{pid}/exports-to-folder {files, folder?} — копии файлов экспорта в папку (без `folder` — выбрать
/// системным диалогом); `{folder: null}` — выбор отменён.
pub async fn exports_to_folder(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let files: Vec<String> = body.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let folder = match body.get("folder").and_then(Value::as_str) {
        Some(f) => Some(std::path::PathBuf::from(f)),
        None => tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title(t!("export-pick-folder")).pick_folder()).await.ok().flatten(),
    };
    let Some(folder) = folder else { return Json(json!({ "folder": null })).into_response() };
    let src = st.workspace.join(&pid).join("exports");
    let mut copied = 0;
    for f in &files {
        let rel = Path::new(f);
        if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            return refuse(StatusCode::BAD_REQUEST, "bad_request", f.clone());
        }
        let name = rel.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        if let Err(e) = std::fs::copy(src.join(rel), folder.join(&name)) {
            return refuse(StatusCode::BAD_REQUEST, "save_failed", format!("{f}: {e}"));
        }
        copied += 1;
    }
    Json(json!({ "folder": folder.to_string_lossy(), "copied": copied })).into_response()
}

#[cfg(test)]
mod book_rebuild_tests {
    use super::*;
    use crate::text::pron_dict::Entry;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use tower::ServiceExt;

    fn book_json() -> serde_json::Value {
        json!({
            "title": "Book", "author": "Author", "lang": "ru",
            "chapters": [
                { "title": "One", "text": "Первый абзац.\n\nВторой абзац." },
                { "title": "Two", "text": "Третья глава." }
            ]
        })
    }

    #[tokio::test]
    async fn a_summary_receipt_creates_a_complete_project() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let preview = import_dir(&state, "book1");
        std::fs::create_dir_all(&preview).unwrap();
        std::fs::write(preview.join("book.json"), serde_json::to_vec(&book_json()).unwrap()).unwrap();
        let body = json!({ "id": "book1", "chapters": [{ "index": 0 }], "summary_only": true });
        let request = Request::post("/projects/from-book")
            .header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = crate::build_router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let receipt: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(receipt.get("project").is_none());
        let project = crate::speech::load(&state.workspace, receipt["project_id"].as_str().unwrap()).unwrap();
        assert_eq!(project.chapters.len(), 1);
        assert_eq!(project.blocks().count(), 2);
    }

    #[tokio::test]
    async fn invalid_or_duplicate_indices_cannot_replace_the_existing_project() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let pid = "rebuild1";
        let project = crate::speech::from_text("Old", "Незатронутый абзац.", "Narrator");
        crate::speech::save(&state.workspace, pid, &project).unwrap();
        let preview = import_dir(&state, "book1");
        std::fs::create_dir_all(&preview).unwrap();
        std::fs::write(preview.join("book.json"), serde_json::to_vec(&book_json()).unwrap()).unwrap();
        let app = crate::build_router(state.clone());
        for chapters in [json!([{ "index": 99 }]), json!([{ "index": 0 }, { "index": 0 }]), json!([{ "index": 0, "text": "***" }])] {
            let body = json!({ "id": "book1", "chapters": chapters, "into": pid });
            let request = Request::post("/projects/from-book")
                .header(header::HOST, "127.0.0.1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::BAD_REQUEST);
            assert!(preview.join("book.json").is_file());
            assert!(!state.workspace.join(pid).join("backups").exists());
        }
        let saved = crate::speech::load(&state.workspace, pid).unwrap();
        assert_eq!(saved.blocks().next().unwrap().text, "Незатронутый абзац.");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rebuilding_a_project_from_a_book_waits_for_the_project_lock_and_keeps_the_rules() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = state.workspace.clone();
        let pid = "rebuild1";
        let mut project = crate::speech::from_text("Old", "Старый текст.", "Narrator");
        project.dictionary = vec![Entry { id: "kept".into(), find: "старый".into(), say: "ст+арый".into(), ..Default::default() }];
        crate::speech::save(&ws, pid, &project).unwrap();
        let import = ws.join(".imports").join("book1");
        std::fs::create_dir_all(&import).unwrap();
        std::fs::write(import.join("book.json"), serde_json::to_vec(&book_json()).unwrap()).unwrap();
        let app = crate::build_router(state);
        // another save holds the project's read-modify-write lock: the rebuild must wait for it instead of reading the
        // project before that save and writing it back afterwards
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let holder = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, pid, |project| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                project.dictionary = vec![Entry { id: "agent".into(), find: "текст".into(), say: "т+екст".into(), ..Default::default() }];
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let body = json!({ "id": "book1", "chapters": [{ "index": 0 }, { "index": 1 }], "names": ["Имя"], "into": pid });
        let request = Request::builder()
            .method("POST")
            .uri("/projects/from-book")
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let mut call = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
        let early = tokio::time::timeout(std::time::Duration::from_millis(150), &mut call).await;
        assert!(early.is_err(), "the rebuild waits for the project's read-modify-write lock");
        go_tx.send(()).unwrap();
        holder.join().unwrap();
        let response = call.await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
        let rebuilt = crate::speech::load(&ws, pid).unwrap();
        assert!(rebuilt.chapters.iter().any(|c| c.title == "One"), "the book's chapters replace the old text");
        let rules: Vec<&str> = rebuilt.dictionary.iter().map(|e| e.id.as_str()).collect();
        assert!(rules.contains(&"agent"), "the save made while the rebuild waited is kept: {rules:?}");
        assert!(rebuilt.dictionary.iter().any(|e| e.find == "Имя"), "the book's names are added: {rules:?}");
        assert_eq!(std::fs::read_dir(ws.join(pid).join("backups")).unwrap().count(), 1, "the old project is kept in a backup");
    }
}

#[cfg(test)]
mod listening_get_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_listening_project_read_names_the_revision_its_body_was_read_at() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = state.workspace.clone();
        let project = crate::listening::ListenProject::new("Recording", "in.wav", "file");
        crate::listening::save(&ws, "listeng1", &project).unwrap();
        let app = crate::build_router(state);
        let request = Request::builder()
            .method("GET")
            .uri("/projects/listeng1")
            .header(header::HOST, "127.0.0.1:8797")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-project-rev"], "1", "a Listening answer names the revision it was read at");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["name"], "Recording");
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
        let mut project = sp::from_lines("Книга", "Анна: Ты опоздал.\nОлег: Автобус.\nОна вздохнула.", &narrator);
        project.chapters[0].title = "Book chapter title".into();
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
            assert_eq!(replaced["chapters"][0]["title"].as_str(), Some("Book chapter title"), "full replacement preserves the chapter title");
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
    async fn deleting_a_project_waits_for_the_project_writer() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let ws = root.path().join("workspace");
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let edit_pid = pid.clone();
        let holder = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, &edit_pid, |project| {
                project.name = "Saved before deletion".into();
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let delete_pid = pid.clone();
        let mut deletion = tokio::spawn(async move {
            send(&app, request("DELETE", &format!("/projects/{delete_pid}"), Value::Null)).await
        });
        assert!(tokio::time::timeout(std::time::Duration::from_millis(150), &mut deletion).await.is_err(), "delete must wait for the project writer");
        go_tx.send(()).unwrap();
        holder.join().unwrap();
        let (status, _) = deletion.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(!ws.join(&pid).join("project.json").is_file());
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
