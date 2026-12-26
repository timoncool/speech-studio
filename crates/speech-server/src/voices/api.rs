//! Маршруты библиотеки голосов: список с карточками, фото, транскрипт рефа, импорт файлов и архивов, экспорт,
//! очистка голоса и распознавание транскрипта задачами очереди.

use std::io::{Read, Write};
use std::path::Path;

use axum::extract::{Multipart, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::voices::{jobs as voice_jobs, library as lib, ref_selection, transfer as voice_transfer};
use crate::voices::jobs::VoicePaths;
use crate::{jobs, AppState};

fn refuse(status: StatusCode, code: &str, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "error": code, "detail": detail.into() }))).into_response()
}

fn bad(detail: impl Into<String>) -> Response {
    let detail = detail.into();
    if detail == lib::CHANGED {
        return refuse(StatusCode::CONFLICT, lib::CHANGED, t!("voice-source-changed"));
    }
    refuse(StatusCode::BAD_REQUEST, "bad_request", detail)
}

fn missing(name: &str) -> Response {
    refuse(StatusCode::NOT_FOUND, "voice_missing", t!("voice-missing", name = name.to_string()))
}

fn joined<T>(r: Result<T, tokio::task::JoinError>) -> Result<T, Response> {
    r.map_err(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))
}

fn paths(st: &AppState) -> VoicePaths {
    VoicePaths { repo_root: st.repo_root.clone(), models_root: st.models_root.clone(), voices_dir: st.voices_dir.clone() }
}

/// Имя голоса ровно как его показал список: `RU_MALE_Zadornov(koncert)` — это имя файла, и очищать его нельзя.
fn exact_name(body: &Value, key: &str) -> Result<String, String> {
    lib::check_name(body.get(key).and_then(Value::as_str).unwrap_or(""))
}

/// Имя, которое голосу дают: его приводит к виду файла `sanitize` (скобки и прочее в новом имени не нужны).
fn new_name(body: &Value, key: &str) -> Result<String, String> {
    let name = lib::sanitize(body.get(key).and_then(Value::as_str).unwrap_or(""));
    if name.is_empty() {
        return Err(t!("voices-bad-name"));
    }
    Ok(name)
}

pub fn listing(dir: &Path) -> Value {
    list_payload(dir, false)
}

fn list_payload(dir: &Path, brief: bool) -> Value {
    let (voices, mut broken) = lib::list(dir);
    let mut items = Vec::new();
    for voice in voices {
        if brief {
            items.push(json!({
                "name": voice.name,
                "card": { "kind": voice.card.kind, "lang": voice.card.lang, "gender": voice.card.gender },
            }));
        } else {
            let snapshot = lib::lock(dir, &voice.name).and_then(|_guard| lib::versioned(dir, &voice.name));
            match snapshot {
                Ok(value) => items.push(value),
                Err(error) => broken.push((voice.name, error)),
            }
        }
    }
    json!({
        "voices": items,
        "broken": broken.into_iter().map(|(name, error)| json!({ "name": name, "error": error })).collect::<Vec<_>>(),
    })
}

/// GET /voices — голоса с карточками; голос с испорченной карточкой — в `broken` с причиной. `?brief=true` — только
/// имя и kind, lang, gender карточки: расшифровки рефов раздувают ответ на сотни голосов.
pub async fn list(State(st): State<AppState>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let dir = st.voices_dir.clone();
    let brief = q.get("brief").is_some_and(|v| v == "true" || v == "1");
    match joined(tokio::task::spawn_blocking(move || list_payload(&dir, brief)).await) {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

/// GET /voices/sample?name= — звук голоса с Range для `<audio>`.
pub async fn sample(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let name = lib::sanitize(q.get("name").map(String::as_str).unwrap_or(""));
    let original = q.get("original").is_some_and(|v| v == "1");
    let path = if original { lib::original_path(&st.voices_dir, &name) } else { lib::audio_path(&st.voices_dir, &name) };
    match path {
        Some(p) => crate::app::serve_file_range(&p, req, None).await,
        None => missing(&name),
    }
}

/// POST /voices/design {description, sample, lang?, count?} — кандидаты голоса по описанию задачей (VoiceDesign).
pub async fn design(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let (description, sample, lang) = (text("description"), text("sample"), text("lang"));
    if description.is_empty() || sample.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "design_empty", t!("voice-design-empty"));
    }
    let count = body.get("count").and_then(Value::as_u64).unwrap_or(3).clamp(1, voice_jobs::DESIGN_MAX as u64) as u32;
    let p = paths(&st);
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        voice_jobs::design(&p, &description, &sample, if lang.is_empty() { "auto" } else { &lang }, count, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::VoiceDesign, Some("voice:design")), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// GET /voices/design/sample?id=&k= — звук кандидата дизайна.
pub async fn design_sample(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let id = q.get("id").map(String::as_str).unwrap_or("");
    let k = q.get("k").and_then(|v| v.parse::<u32>().ok());
    match (id.chars().all(|c| c.is_ascii_hexdigit()) && !id.is_empty(), k) {
        (true, Some(k)) => {
            let file = voice_jobs::design_dir(&st.voices_dir, id).join(format!("{k}.wav"));
            if file.is_file() { crate::app::serve_file_range(&file, req, None).await } else { refuse(StatusCode::NOT_FOUND, "design_gone", t!("voice-design-gone")) }
        }
        _ => refuse(StatusCode::NOT_FOUND, "design_gone", t!("voice-design-gone")),
    }
}

/// POST /voices/design/keep {id, k, name, description, sample, lang?} — кандидат становится голосом библиотеки.
pub async fn design_keep(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let k = body.get("k").and_then(Value::as_u64).unwrap_or(0) as u32;
    let p = paths(&st);
    let (id, name, description, sample, lang) = (text("id"), text("name"), text("description"), text("sample"), text("lang"));
    let name = if name.trim().is_empty() { t!("voice-design-name") } else { name };
    match joined(tokio::task::spawn_blocking(move || voice_jobs::design_keep(&p, &id, k, &name, &description, &sample, if lang.is_empty() { "auto" } else { &lang })).await) {
        Ok(Ok(v)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": v })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/transfer {source, lang, text} — образец голоса `source` в другом языке задачей (VoiceTransfer).
pub async fn transfer(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let source = match exact_name(&body, "source") { Ok(n) => n, Err(e) => return bad(e) };
    let lang = body["lang"].as_str().unwrap_or("").trim().to_string();
    let text = body["text"].as_str().unwrap_or("").trim().to_string();
    if let Err(e) = voice_transfer::validate_text(&lang, &text) {
        return bad(e);
    }
    if lib::audio_path(&st.voices_dir, &source).is_none() {
        return missing(&source);
    }
    if let Err(e) = crate::engines::qwen_tts::build(&st.models_root) {
        return bad(e);
    }
    if !voice_transfer::model_installed(&st.models_root) {
        return refuse(StatusCode::CONFLICT, "transfer_model_missing", t!("voice-transfer-model"));
    }
    let models = st.models_root.clone();
    let voices = st.voices_dir.clone();
    let job: jobs::JobFn = Box::new(move |progress| voice_transfer::generate(&models, &voices, &source, &lang, &text, &|event| progress(event)));
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::VoiceTransfer, Some("voice:transfer")), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// GET /voices/transfer/sample?id= — звук образца переноса с Range для `<audio>`.
pub async fn transfer_sample(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let id = q.get("id").map(String::as_str).unwrap_or("");
    match voice_transfer::preview_audio(&st.voices_dir, id) {
        Some(path) => crate::app::serve_file_range(&path, req, None).await,
        None => refuse(StatusCode::NOT_FOUND, "transfer_gone", t!("voice-transfer-gone")),
    }
}

/// POST /voices/transfer/keep {id, name} — прослушанный образец становится голосом библиотеки.
pub async fn transfer_keep(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = body["id"].as_str().unwrap_or("").to_string();
    let name = match new_name(&body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    if !name.chars().any(char::is_alphanumeric) {
        return bad(t!("voice-transfer-name"));
    }
    let dir = st.voices_dir.clone();
    match joined(tokio::task::spawn_blocking(move || {
        let _guard = lib::lock(&dir, &name)?;
        voice_transfer::keep(&dir, &id, &name)?;
        lib::versioned(&dir, &name)
    }).await) {
        Ok(Ok(voice)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": voice })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// GET /voices/photo?name= — фото персоны.
pub async fn photo(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let name = lib::sanitize(q.get("name").map(String::as_str).unwrap_or(""));
    match lib::photo_path(&st.voices_dir, &name) {
        Some(p) => crate::app::serve_file_range(&p, req, None).await,
        None => refuse(StatusCode::NOT_FOUND, "no_photo", name),
    }
}

/// POST /voices/photo (multipart: name, file) — поставить фото.
pub async fn set_photo(State(st): State<AppState>, mut multipart: Multipart) -> Response {
    let mut name = String::new();
    let mut file: Option<(Vec<u8>, String)> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        let field_name = field.name().unwrap_or("").to_string();
        let fname = field.file_name().map(str::to_string);
        let data = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return bad(e.to_string()),
        };
        match field_name.as_str() {
            "name" => name = lib::sanitize(&String::from_utf8_lossy(&data)),
            _ => {
                let ext = fname.as_deref().and_then(|f| Path::new(f).extension()).and_then(|e| e.to_str()).unwrap_or("").to_string();
                file = Some((data.to_vec(), ext));
            }
        }
    }
    let Some((bytes, ext)) = file else { return bad("no photo file") };
    let dir = st.voices_dir.clone();
    let n = name.clone();
    match joined(tokio::task::spawn_blocking(move || {
        let _guard = lib::lock(&dir, &n)?;
        lib::set_photo(&dir, &n, &bytes, &ext)?;
        lib::versioned(&dir, &n)
    }).await) {
        Ok(Ok(v)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": v })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

enum Edit {
    Card,
    Transcript,
}

fn edit_voice(dir: &Path, body: &Value, edit: Edit, publish: impl FnOnce(Value) -> bool) -> Response {
    let name = match exact_name(body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    let expected = match body.get("expected_revision") {
        None => None,
        Some(Value::String(s)) if s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) => Some(s.to_ascii_lowercase()),
        _ => return bad("expected_revision must be a 64-digit hexadecimal string"),
    };
    if expected.is_none() && lib::audio_path(dir, &name).is_none() {
        return bad(t!("voice-missing", name = name));
    }
    let current = match lib::voice_revision(dir, &name) {
        Ok(value) => value,
        Err(e) => return bad(e),
    };
    if expected.is_some_and(|v| v != current) {
        return bad(lib::CHANGED);
    }
    let result = match edit {
        Edit::Card => lib::patch_card(dir, &name, &current, &body["card"]),
        Edit::Transcript => {
            let Some(text) = body.get("text").and_then(Value::as_str) else { return bad("text must be a string") };
            if !text.is_empty() && text.trim().is_empty() {
                return bad("use an empty string to remove the transcript");
            }
            lib::save_transcript(dir, &name, &current, text, None, false)
        }
    };
    match result {
        Ok(voice) => {
            publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": voice })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// POST /voices/card {name, card: {...}} — поменять карточку персоны.
pub async fn set_card(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let dir = st.voices_dir.clone();
    joined(tokio::task::spawn_blocking(move || edit_voice(&dir, &body, Edit::Card, crate::app::publish)).await)
        .unwrap_or_else(|response| response)
}

/// POST /voices/transcript {name, text} — транскрипт рефа рукой: пустой текст убирает его.
pub async fn set_transcript(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let dir = st.voices_dir.clone();
    joined(tokio::task::spawn_blocking(move || edit_voice(&dir, &body, Edit::Transcript, crate::app::publish)).await)
        .unwrap_or_else(|response| response)
}

pub(crate) async fn enqueue(p: VoicePaths, queue: &jobs::JobQueue, kind: jobs::JobKind, name: String, then_transcribe: bool) -> Response {
    if lib::audio_path(&p.voices_dir, &name).is_none() {
        return missing(&name);
    }
    let dir = p.voices_dir.clone();
    let n = name.clone();
    let expected = match joined(tokio::task::spawn_blocking(move || lib::voice_revision(&dir, &n)).await) {
        Ok(Ok(rev)) => rev,
        Ok(Err(e)) => return bad(e),
        Err(r) => return r,
    };
    enqueue_expected(p, queue, kind, name, then_transcribe, expected).await
}

async fn enqueue_expected(
    p: VoicePaths, queue: &jobs::JobQueue, kind: jobs::JobKind, name: String, then_transcribe: bool, expected: String,
) -> Response {
    if kind == jobs::JobKind::VoiceClean && !voice_jobs::clean_ready(&p) {
        return refuse(StatusCode::CONFLICT, "clean_missing", t!("voice-clean-missing"));
    }
    let key = format!("voice:{name}");
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        run_job(kind, then_transcribe, &expected,
            |rev| voice_jobs::clean_expected(&p, &name, Some(rev), &cb),
            |rev| voice_jobs::transcribe_expected(&p, &name, "", Some(rev), &cb),
            crate::app::publish)
    });
    match queue.enqueue(jobs::JobMeta::new(kind, Some(&key)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

fn run_job(
    kind: jobs::JobKind, then_transcribe: bool, expected: &str,
    clean: impl FnOnce(&str) -> Result<(Value, String), String>,
    transcribe: impl FnOnce(&str) -> Result<Value, String>,
    mut publish: impl FnMut(Value) -> bool,
) -> Result<Value, String> {
    if kind == jobs::JobKind::VoiceClean {
        let (cleaned, revision) = clean(expected)?;
        publish(json!({ "changed": "voices" }));
        if !then_transcribe {
            return Ok(cleaned);
        }
        let transcript = transcribe(&revision)?;
        publish(json!({ "changed": "voices" }));
        Ok(json!({ "cleaned": cleaned, "transcript": transcript }))
    } else {
        let result = transcribe(expected)?;
        publish(json!({ "changed": "voices" }));
        Ok(result)
    }
}

/// POST /voices/transcribe {name} — распознать транскрипт рефа задачей.
pub async fn transcribe(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    match exact_name(&body, "name") {
        Ok(name) => enqueue(paths(&st), &st.jobs, jobs::JobKind::VoiceTranscript, name, false).await,
        Err(e) => bad(e),
    }
}

/// POST /voices/clean {name} — очистить голос от музыки и шума задачей. Нет Roformer — 409 clean_missing.
pub async fn clean(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    match exact_name(&body, "name") {
        Ok(name) => enqueue(paths(&st), &st.jobs, jobs::JobKind::VoiceClean, name, false).await,
        Err(e) => bad(e),
    }
}

/// POST /voices/denoise {name, db?} — убрать шум из голоса задачей (DPDFNet); `db` — предел подавления, 0 или нет — без
/// предела.
pub async fn denoise(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let p = paths(&st);
    let name = match exact_name(&body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    if lib::audio_path(&p.voices_dir, &name).is_none() {
        return missing(&name);
    }
    let limit = body.get("db").and_then(Value::as_f64).filter(|d| *d > 0.0).map(|d| d.min(100.0) as f32);
    let expected = match lib::voice_revision(&p.voices_dir, &name) { Ok(v) => v, Err(e) => return bad(e) };
    let key = format!("voice:{name}");
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        let res = voice_jobs::denoise_expected(&p, &name, limit, Some(&expected), &cb)?;
        crate::app::publish(json!({ "changed": "voices" }));
        Ok(res)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::VoiceClean, Some(&key)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// POST /voices/level {name, measure?} — the voice's reference loudness: `measure` only measures it (and keeps it on the
/// card), otherwise the reference is brought to −20 LUFS as a voice added from a file, its sound before kept as the
/// original («Restore the original» brings it back). Answers `lufs` and whether it is `quiet` (under −26 LUFS).
pub async fn level(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let dir = st.voices_dir.clone();
    let name = match exact_name(&body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    if lib::audio_path(&dir, &name).is_none() {
        return missing(&name);
    }
    let measure = body.get("measure").and_then(Value::as_bool).unwrap_or(false);
    let n = name.clone();
    match joined(tokio::task::spawn_blocking(move || if measure { lib::measure_level(&dir, &n) } else { lib::level_voice(&dir, &n) }).await) {
        Ok(Ok(lufs)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(json!({ "name": name, "lufs": lufs, "quiet": lufs < lib::QUIET_LUFS })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/restore {name} — вернуть звук до очистки.
pub async fn restore(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let name = match exact_name(&body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    let dir = st.voices_dir.clone();
    match joined(tokio::task::spawn_blocking(move || lib::restore(&dir, &name)).await) {
        Ok(Ok(v)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": v })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/rename {from, to}: the projects that speak with the voice follow its new name.
pub async fn rename(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let from = match exact_name(&body, "from") { Ok(n) => n, Err(e) => return bad(e) };
    let to = match new_name(&body, "to") { Ok(n) => n, Err(e) => return bad(e) };
    let dir = st.voices_dir.clone();
    let app = st.clone();
    match joined(tokio::task::spawn_blocking(move || crate::app::rename_voice(&app, &from, &to).map(|_| listing(&dir))).await) {
        Ok(Ok(v)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(v).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// Имя, повторённое в запросе, — одно удаление: второй проход по тому же имени упал бы уже после первого, оставив
/// запрос неуспешным при уже удалённых файлах.
fn unique_names(names: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names.into_iter().filter(|name| seen.insert(name.clone())).collect()
}

/// POST /voices/delete {name} или {names: [...]} — удалить голос или несколько сразу. Сначала проверяются все имена:
/// голос из выбора не должен остаться невидимым, а удалённые файлы — потеряться из-за одного чужого имени.
pub async fn delete(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let names: Vec<String> = match body.get("names") {
        Some(Value::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                match lib::check_name(item.as_str().unwrap_or("")) {
                    Ok(n) => names.push(n),
                    Err(e) => return bad(e),
                }
            }
            names
        }
        _ => match exact_name(&body, "name") {
            Ok(n) => vec![n],
            Err(e) => return bad(e),
        },
    };
    if names.is_empty() {
        return bad(t!("voices-bad-name"));
    }
    let names = unique_names(names);
    let dir = st.voices_dir.clone();
    match joined(tokio::task::spawn_blocking(move || -> Result<Value, String> {
        for name in &names {
            lib::audio_path(&dir, name).ok_or_else(|| t!("voice-missing", name = name.clone()))?;
        }
        for name in &names {
            lib::delete(&dir, name)?;
        }
        let mut answer = listing(&dir);
        if let Value::Object(o) = &mut answer {
            o.insert("deleted".into(), json!(names));
        }
        Ok(answer)
    }).await) {
        Ok(Ok(v)) => {
            crate::app::publish(json!({ "changed": "voices" }));
            Json(v).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/import (multipart: file…, name?, clean?, transcribe?) — голоса из звуковых файлов. Каждый файл
/// становится голосом с громкостью рефа; `clean=1` и `transcribe=1` ставят задачи на каждый новый голос.
pub async fn import(State(st): State<AppState>, mut multipart: Multipart) -> Response {
    let mut base = String::new();
    let (mut want_clean, mut want_transcribe) = (crate::engines::models::voice_clean_default(&st.models_root), true);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let field_name = field.name().unwrap_or("").to_string();
        let fname = field.file_name().map(str::to_string);
        let data = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return bad(e.to_string()),
        };
        match field_name.as_str() {
            "name" => base = lib::sanitize(&String::from_utf8_lossy(&data)),
            "clean" => want_clean = data.as_ref() == b"1",
            "transcribe" => want_transcribe = data.as_ref() == b"1",
            _ => files.push((fname.unwrap_or_default(), data.to_vec())),
        }
    }
    if files.is_empty() {
        return bad("no audio file");
    }
    let p = paths(&st);
    if want_clean && !voice_jobs::clean_ready(&p) {
        return refuse(StatusCode::CONFLICT, "clean_missing", t!("voice-clean-missing"));
    }
    let dir = st.voices_dir.clone();
    let single = files.len() == 1;
    let res = joined(tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>, String> {
        let mut names = Vec::new();
        for (fname, data) in files {
            let path = Path::new(&fname);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !lib::AUDIO_EXTS.contains(&ext.as_str()) {
                return Err(t!("voice-bad-audio", name = fname.clone()));
            }
            let stem = lib::sanitize(path.file_stem().and_then(|s| s.to_str()).unwrap_or(""));
            let name = if single && !base.is_empty() { base.clone() } else { stem };
            let work = tempfile::Builder::new().prefix("import-").tempdir().map_err(|e| e.to_string())?;
            let src = work.path().join(format!("in.{ext}"));
            std::fs::write(&src, &data).map_err(|e| format!("{}: {e}", src.display()))?;
            let card = lib::VoiceCard { source: "file".into(), ..lib::guess_card(&name) };
            let voice = lib::import_reference(&dir, &name, &src, card, "")?;
            names.push((voice["name"].as_str().expect("voice name").into(), voice["revision"].as_str().expect("voice revision").into()));
            crate::app::publish(json!({ "changed": "voices" }));
        }
        Ok(names)
    })
    .await);
    let imported = match res {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => return bad(e),
        Err(r) => return r,
    };
    let mut names = Vec::new();
    let mut jobs_started = Vec::new();
    for (n, revision) in imported {
        if want_clean {
            jobs_started.push(job_id(enqueue_expected(paths(&st), &st.jobs, jobs::JobKind::VoiceClean, n.clone(), want_transcribe, revision).await).await);
        } else if want_transcribe {
            jobs_started.push(job_id(enqueue_expected(paths(&st), &st.jobs, jobs::JobKind::VoiceTranscript, n.clone(), false, revision).await).await);
        }
        names.push(n);
    }
    Json(json!({ "names": names, "jobs": jobs_started })).into_response()
}

async fn job_id(r: Response) -> Value {
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status.is_success() { json!({ "job_id": v["job_id"] }) } else { json!({ "error": v }) }
}

/// Архив выбранных голосов со всеми их файлами (звук, транскрипт, карточка, фото).
pub fn export_zip(dir: &Path, names: &[String]) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for name in names {
            lib::audio_path(dir, name).ok_or_else(|| t!("voice-missing", name = name.clone()))?;
            let exts: Vec<&str> = lib::AUDIO_EXTS.iter().chain(lib::PHOTO_EXTS.iter()).chain(["txt", "json", "words.json"].iter()).copied().collect();
            for ext in exts {
                let p = dir.join(format!("{name}.{ext}"));
                if !p.is_file() {
                    continue;
                }
                let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                zip.start_file(format!("{name}.{ext}"), opts).map_err(|e| e.to_string())?;
                zip.write_all(&bytes).map_err(|e| e.to_string())?;
            }
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

/// Голоса из архива экспорта: имя, занятое в библиотеке, получает номер; повторный импорт того же голоса
/// (тот же звук побайтно) распознаётся и пропускается.
pub fn import_zip(dir: &Path, bytes: &[u8]) -> Result<(Vec<String>, Vec<String>), String> {
    let (added, same) = import_zip_mapped(dir, bytes)?;
    Ok((added.into_iter().map(|(_, to)| to).collect(), same))
}

/// То же, что `import_zip`, с исходным именем каждого добавленного голоса: `(как звался в архиве, как назван здесь)`.
pub fn import_zip_mapped(dir: &Path, bytes: &[u8]) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut groups: std::collections::BTreeMap<String, Vec<(String, Vec<u8>)>> = Default::default();
    let mut stems = std::collections::HashMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let entry = Path::new(f.name().map_err(|e| e.to_string())?.as_ref()).file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let Some((stem, ext)) = entry.strip_suffix(".words.json").map(|stem| (stem, "words.json")).or_else(|| entry.rsplit_once('.')) else { continue };
        let name = lib::sanitize(stem);
        let ext = ext.to_ascii_lowercase();
        let known = lib::AUDIO_EXTS.contains(&ext.as_str()) || lib::PHOTO_EXTS.contains(&ext.as_str()) || ext == "txt" || ext == "json" || ext == "words.json";
        if name.is_empty() || !known {
            continue;
        }
        if stems.insert(name.to_lowercase(), stem.to_owned()).is_some_and(|old| old != stem) {
            return Err(format!("ambiguous voice name in archive: {name}"));
        }
        let mut data = Vec::new();
        f.read_to_end(&mut data).map_err(|e| e.to_string())?;
        groups.entry(name).or_default().push((ext, data));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (mut added, mut same) = (Vec::new(), Vec::new());
    for (name, files) in groups {
        let Some((_, audio)) = files.iter().find(|(e, _)| lib::AUDIO_EXTS.contains(&e.as_str())) else { continue };
        if let Some(existing) = lib::audio_path(dir, &name) {
            if std::fs::read(&existing).map_err(|e| format!("{}: {e}", existing.display()))? == *audio {
                same.push(name);
                continue;
            }
        }
        let target = lib::free_name(dir, &name);
        lib::import_files(dir, &target, &files)?;
        added.push((name, target));
    }
    Ok((added, same))
}

/// POST /voices/export {names, path?} — ZIP выбранных голосов: ответом или файлом по пути (для агента).
pub async fn export(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let names: Vec<String> = body.get("names").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(lib::sanitize).collect()).unwrap_or_default();
    if names.is_empty() {
        return bad("no voices chosen");
    }
    let target = body.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
    let dir = st.voices_dir.clone();
    let made = joined(tokio::task::spawn_blocking(move || export_zip(&dir, &names)).await);
    if let (Some(target), Ok(Ok(bytes))) = (target, &made) {
        return match std::fs::write(&target, bytes) {
            Ok(()) => Json(json!({ "path": target.to_string_lossy(), "bytes": bytes.len() })).into_response(),
            Err(e) => bad(format!("{}: {e}", target.display())),
        };
    }
    match made {
        Ok(Ok(bytes)) => (
            [
                (axum::http::header::CONTENT_TYPE, "application/zip".to_string()),
                (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=\"voices.zip\"".to_string()),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/import-zip (multipart: file) — голоса из архива экспорта.
pub async fn import_zip_route(State(st): State<AppState>, mut multipart: Multipart) -> Response {
    let mut data = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.bytes().await {
            Ok(b) => data = Some(b.to_vec()),
            Err(e) => return bad(e.to_string()),
        }
    }
    let Some(bytes) = data else { return bad("no archive") };
    let dir = st.voices_dir.clone();
    match joined(tokio::task::spawn_blocking(move || import_zip(&dir, &bytes)).await) {
        Ok(Ok((added, same))) => {
            if !added.is_empty() {
                crate::app::publish(json!({ "changed": "voices" }));
            }
            Json(json!({ "added": added, "already": same })).into_response()
        }
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ref_selection::tests::{convert_wav, cut_wav, fixture, selected};

    #[tokio::test]
    async fn protected_reference_options_cannot_fall_through_to_a_manual_cut() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let found = selected(&p, "current");
        let before = lib::versioned(dir, "A").unwrap();
        let manual = json!({"name":"A", "start":0.25, "end":2.25});
        let mut request = manual.clone();
        request["source"] = found["source"].clone();
        request["expected_revision"] = found["revision"].clone();
        let reject = |body: &Value| {
            apply_reference(&p, body, convert_wav, |_, _, _, _| panic!("invalid cut"), |_| panic!("false event"))
        };
        for key in ["source", "expected_revision", "keep_as"] {
            let mut partial = manual.clone();
            partial[key] = if key == "keep_as" { json!("B") } else { request[key].clone() };
            assert_eq!(reject(&partial).status(), StatusCode::BAD_REQUEST);
            for invalid in [json!(null), json!(true), json!(1), json!(""), json!(" ")] {
                let mut body = request.clone();
                body[key] = invalid;
                assert_eq!(reject(&body).status(), StatusCode::BAD_REQUEST);
            }
        }
        for (key, invalid) in [
            ("source", json!("auto")), ("source", json!("invalid")), ("expected_revision", json!("f".repeat(40))),
            ("expected_revision", json!("x".repeat(64))), ("keep_as", json!("../B")), ("keep_as", json!("B.")),
            ("keep_as", json!("A")), ("start", json!(0.25001)), ("start", json!(-1)), ("end", json!(0.25)),
            ("end", json!(8.0)), ("end", json!("2.25")),
        ] {
            let mut body = request.clone();
            body[key] = invalid;
            assert_eq!(reject(&body).status(), StatusCode::BAD_REQUEST, "{body}");
        }
        let mut stale = request.clone();
        stale["expected_revision"] = before["revision"].clone();
        let conflict = reject(&stale);
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(conflict.into_body(), 65536).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["error"], lib::CHANGED);
        assert_eq!(lib::versioned(dir, "A").unwrap(), before);
        let mut events = Vec::new();
        let mut send = |event| { events.push(event); true };
        request["keep_as"] = json!("B");
        request["text"] = json!("wrong");
        let response = apply_reference(&p, &request, convert_wav, cut_wav, &mut send);
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
        let voice = serde_json::from_slice::<Value>(&bytes).unwrap()["voice"].clone();
        assert_eq!(voice, lib::versioned(dir, "B").unwrap());
        assert_eq!(voice["transcript"], "你好。");
        assert_eq!(apply_reference(&p, &manual, convert_wav, cut_wav, &mut send).status(), StatusCode::OK);
        assert_eq!(lib::read_transcript(dir, "A").unwrap(), "你 好。 又");
        assert_eq!(events, vec![json!({"changed":"voices"}); 2]);
    }

    #[test]
    fn busy_source_or_destination_at_commit_cannot_publish_an_event_or_partial_files() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let found = selected(&p, "current");
        let before = lib::versioned(dir, "A").unwrap();
        let body = json!({
            "name":"A", "start":0.25, "end":2.25, "source":"current",
            "expected_revision":found["revision"], "keep_as":"B",
        });
        for name in ["A", "B"] {
            let mut guard = None;
            let result = apply_reference(&p, &body, convert_wav, |src, dst, start, end| {
                cut_wav(src, dst, start, end)?;
                guard = Some(lib::lock(dir, name)?);
                Ok(())
            }, |_| panic!("false event"));
            assert_eq!(result.status(), StatusCode::CONFLICT);
            assert_eq!(lib::versioned(dir, "A").unwrap(), before);
            assert!(lib::audio_path(dir, "B").is_none());
        }
        let result = apply_reference(&p, &body, convert_wav, |src, dst, start, end| {
            cut_wav(src, dst, start, end)?;
            lib::write_transcript(dir, "B", "other")
        }, |_| panic!("false event"));
        assert_eq!(result.status(), StatusCode::CONFLICT);
        assert_eq!(lib::versioned(dir, "A").unwrap(), before);
        assert_eq!(lib::read_transcript(dir, "B").unwrap(), "other");
        for ext in ["wav", "words.json", "json"] {
            assert!(!dir.join(format!("B.{ext}")).exists());
        }
    }

    #[tokio::test]
    async fn manual_edits_validate_before_publication_and_return_the_committed_revisions() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::audio::wavio::write_mono_f32(&dir.join("A.wav"), &[0.2; 800], 8000).unwrap();
        let card = lib::VoiceCard {
            consent: "own".into(), favorite: true, source_revision: Some("f".repeat(40)),
            tags: vec!["warm".into()], transcript_auto: true, ..Default::default()
        };
        lib::write_card(dir, "A", &card).unwrap();
        lib::write_transcript(dir, "A", "old").unwrap();
        lib::write_words(dir, "A", &[]).unwrap();
        std::fs::create_dir(dir.join(".work")).unwrap();
        let receipt = dir.join(".work/A.snapshot");
        std::fs::write(&receipt, b"catalogue").unwrap();
        let initial = listing(dir)["voices"][0].clone();
        assert_eq!(initial["revision"], lib::voice_revision(dir, "A").unwrap());
        assert_eq!(initial["audio_revision"], lib::audio_revision(&dir.join("A.wav")).unwrap());
        assert_eq!(list_payload(dir, true), json!({"voices":[{"name":"A","card":{"kind":"clone","lang":"","gender":""}}],"broken":[]}));
        let mut events = Vec::new();
        let mut send = |event| { events.push(event); true };
        for invalid in [
            json!({"name":"A"}), json!({"name":"A","text":null}), json!({"name":"A","text":5}),
            json!({"name":"A","text":" "}), json!({"name":"A","text":false}),
        ] {
            assert_eq!(edit_voice(dir, &invalid, Edit::Transcript, &mut send).status(), StatusCode::BAD_REQUEST);
        }
        for invalid in [json!(null), json!(true), json!(""), json!("a".repeat(40)), json!("z".repeat(64))] {
            let body = json!({"name":"A","text":"","card":{"favorite":false},"expected_revision":invalid});
            for edit in [Edit::Card, Edit::Transcript] {
                assert_eq!(edit_voice(dir, &body, edit, &mut send).status(), StatusCode::BAD_REQUEST);
            }
        }
        assert_eq!(listing(dir)["voices"][0], initial);
        let old_client = json!({"name":"A", "text":"mine"});
        let result = edit_voice(dir, &old_client, Edit::Transcript, &mut send);
        assert_eq!(result.status(), StatusCode::OK);
        let body = axum::body::to_bytes(result.into_body(), 65536).await.unwrap();
        let updated = serde_json::from_slice::<Value>(&body).unwrap()["voice"].clone();
        assert_eq!(updated, listing(dir)["voices"][0]);
        assert_ne!(updated["revision"], initial["revision"]);
        assert_eq!(updated["audio_revision"], initial["audio_revision"]);
        assert_eq!(updated["transcript"], "mine");
        assert!(lib::read_words(dir, "A").is_none());
        assert_eq!(lib::read_card(dir, "A").unwrap(), lib::VoiceCard { transcript_auto: false, ..card });
        let stale = json!({"name":"A","text":"","card":{"favorite":false},"expected_revision":initial["revision"]});
        for edit in [Edit::Transcript, Edit::Card] {
            let conflict = edit_voice(dir, &stale, edit, &mut send);
            assert_eq!(conflict.status(), StatusCode::CONFLICT);
            let body = axum::body::to_bytes(conflict.into_body(), 65536).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["error"], "voice_source_changed");
        }
        assert_eq!(listing(dir)["voices"][0], updated);
        let patch = json!({"name":"A","card":{"favorite":false},"expected_revision":updated["revision"]});
        let result = edit_voice(dir, &patch, Edit::Card, &mut send);
        assert_eq!(result.status(), StatusCode::OK);
        let body = axum::body::to_bytes(result.into_body(), 65536).await.unwrap();
        let saved = serde_json::from_slice::<Value>(&body).unwrap()["voice"].clone();
        assert_eq!(saved, listing(dir)["voices"][0]);
        assert_eq!(saved["card"]["favorite"], false);
        assert_eq!(saved["card"]["source_revision"], "f".repeat(40));
        std::fs::write(dir.join("A.lab"), "pack").unwrap();
        std::fs::write(dir.join("A.WAV.txt"), "pack").unwrap();
        lib::write_words(dir, "A", &[]).unwrap();
        let clear = json!({"name":"A","text":"","expected_revision":lib::voice_revision(dir,"A").unwrap()});
        assert_eq!(edit_voice(dir, &clear, Edit::Transcript, &mut send).status(), StatusCode::OK);
        assert!(lib::read_transcript(dir, "A").is_none() && lib::read_words(dir, "A").is_none());
        assert!(!dir.join("A.WAV.txt").exists() && !dir.join("A.lab").exists());
        assert_eq!(events, vec![json!({"changed":"voices"}); 3]);
        assert_eq!(std::fs::read(receipt).unwrap(), b"catalogue");
    }

    #[test]
    fn full_listing_cannot_read_through_a_voice_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["A", "B"] {
            crate::audio::wavio::write_mono_f32(&dir.join(format!("{name}.wav")), &[0.1; 800], 8000).unwrap();
        }
        let guard = lib::lock(dir, "A").unwrap();
        let full = listing(dir);
        assert_eq!(full["voices"].as_array().unwrap().len(), 1);
        assert_eq!(full["voices"][0]["name"], "B");
        assert_eq!(full["broken"], json!([{"name":"A","error":lib::CHANGED}]));
        let brief = list_payload(dir, true);
        assert_eq!(brief["voices"].as_array().unwrap().len(), 2);
        assert!(brief["voices"][0].get("revision").is_none());
        drop(guard);
        let rev = lib::voice_revision(dir, "A").unwrap();
        lib::commit_transcript(dir, "A", &rev, "new", None, false).unwrap();
        let full = listing(dir);
        assert_eq!(full["voices"][0]["revision"], lib::voice_revision(dir, "A").unwrap());
        assert_eq!(full["voices"][0]["transcript"], "new");
        assert_eq!(full["broken"], json!([]));
    }

    #[test]
    fn clean_then_recognise_inherits_the_exact_commit_and_reports_only_publications() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::audio::wavio::write_mono_f32(&dir.join("A.wav"), &[0.2; 800], 8000).unwrap();
        let initial = lib::voice_revision(dir, "A").unwrap();
        let mut events = Vec::new();
        let result = run_job(jobs::JobKind::VoiceClean, true, &initial, |expected| {
            let source = lib::Snapshot::capture(dir, "A", Some(expected))?;
            let input = source.audio.clone();
            let saved = source.replace_audio("A", &input, true, |_, dst| {
                crate::audio::wavio::write_mono_f32(dst, &[0.3; 800], 8000)
            }, |_| unreachable!())?;
            Ok((json!({"cleaned":true}), saved["revision"].as_str().unwrap().into()))
        }, |revision| {
            assert_ne!(revision, initial);
            voice_jobs::transcribe_with(dir, "A", Some(revision), |_| panic!("must not recognise another version"))
        }, |event| {
            events.push(event);
            let cleaned = lib::voice_revision(dir, "A").unwrap();
            lib::commit_transcript(dir, "A", &cleaned, "mine", None, false).unwrap();
            true
        });
        assert_eq!(result.unwrap_err(), lib::CHANGED);
        assert_eq!(events, [json!({"changed":"voices"})]);
        assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("mine"));
        assert!(lib::read_card(dir, "A").unwrap().cleaned);
        assert!(!dir.join(".work/A.snapshot").exists());
    }

    #[test]
    fn an_invalid_or_colliding_import_cannot_publish_partial_audio() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut files = vec![("mp3".into(), b"audio".to_vec()), ("json".into(), b"{".to_vec())];
        assert!(lib::import_files(dir, "A", &files).is_err());
        assert!(lib::audio_path(dir, "A").is_none());
        files.pop();
        std::fs::write(dir.join("A.txt"), "other").unwrap();
        assert!(lib::import_files(dir, "A", &files).is_err());
        assert!(lib::audio_path(dir, "A").is_none());
        assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("other"));
    }

    #[test]
    fn an_exported_voice_comes_back_whole_and_a_second_import_is_recognised() {
        let a = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("Анна.wav"), b"RIFFaudio").unwrap();
        std::fs::write(a.path().join("Анна.txt"), "привет").unwrap();
        std::fs::write(a.path().join("Анна.jpg"), b"jpg").unwrap();
        lib::write_card(a.path(), "Анна", &lib::VoiceCard { favorite: true, gender: "female".into(), ..Default::default() }).unwrap();
        let zip = export_zip(a.path(), &["Анна".to_string()]).unwrap();

        let b = tempfile::tempdir().unwrap();
        let (added, same) = import_zip(b.path(), &zip).unwrap();
        assert_eq!((added, same.len()), (vec!["Анна".to_string()], 0));
        let v = lib::get(b.path(), "Анна").unwrap();
        assert!(v.card.favorite && v.transcript.as_deref() == Some("привет") && v.photo.as_deref() == Some("jpg"));

        let (added, same) = import_zip(b.path(), &zip).unwrap();
        assert!(added.is_empty() && same == ["Анна"]);

        std::fs::write(b.path().join("Анна.wav"), b"RIFFother").unwrap();
        let (added, _) = import_zip(b.path(), &zip).unwrap();
        assert_eq!(added, ["Анна 2"], "a different voice under a taken name gets a number");
    }

    #[test]
    fn exporting_a_voice_that_is_not_there_fails() {
        let a = tempfile::tempdir().unwrap();
        assert!(export_zip(a.path(), &["нет".to_string()]).is_err());
    }

    #[test]
    fn a_name_repeated_in_a_batch_is_deleted_once() {
        let names = vec!["Анна".to_string(), "Борис".to_string(), "Анна".to_string()];
        assert_eq!(unique_names(names), vec!["Анна".to_string(), "Борис".to_string()]);
    }
}

/// POST /voices/ref-candidates {name, source?} — куски рефа по сохранённым словам выбранной записи.
pub async fn ref_candidates(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let Ok(name) = exact_name(&body, "name") else { return bad(t!("voice-ref-invalid")) };
    let source = match body.get("source").map(Value::as_str) {
        None | Some(Some("current")) => "current",
        Some(Some("original")) => "original",
        Some(Some("auto")) => "auto",
        _ => return bad(t!("voice-ref-invalid")),
    };
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || ref_selection::select(&p, &name, source)).await) {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e == lib::CHANGED => bad(e),
        Ok(Err(e)) => refuse(StatusCode::CONFLICT, "no_candidates", e),
        Err(r) => r,
    }
}

/// POST /voices/ref-apply {name, start, end, source?, expected_revision?, keep_as?}.
pub async fn ref_apply(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let p = paths(&st);
    joined(tokio::task::spawn_blocking(move || {
        apply_reference(&p, &body, ref_selection::convert, crate::audio::media::trim_ref, crate::app::publish)
    }).await).unwrap_or_else(|response| response)
}

fn apply_reference(
    p: &VoicePaths, body: &Value, convert: ref_selection::Convert,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
    publish: impl FnOnce(Value) -> bool,
) -> Response {
    let invalid = || bad(t!("voice-ref-invalid"));
    let Ok(name) = exact_name(body, "name") else { return invalid() };
    let (Some(start), Some(end)) = (body["start"].as_f64(), body["end"].as_f64()) else {
        return invalid();
    };
    if !(start >= 0.0 && start < end && end.is_finite()) {
        return invalid();
    }
    let result = if ["source", "expected_revision", "keep_as"].iter().all(|key| body.get(*key).is_none()) {
        lib::trim(&p.voices_dir, &name, start, end, cut)
    } else {
        let Some(source @ ("current" | "original")) = body["source"].as_str() else { return invalid() };
        let Some(expected) = body["expected_revision"].as_str() else { return invalid() };
        if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
            return invalid();
        }
        let keep_as = match body.get("keep_as") {
            None => None,
            Some(Value::String(target)) if !target.is_empty() && lib::sanitize(target) == *target => Some(target.as_str()),
            _ => return invalid(),
        };
        let expected = expected.to_ascii_lowercase();
        let choice = ref_selection::Choice { source, expected: &expected, keep_as, start, end };
        ref_selection::apply(p, &name, choice, convert, cut)
    };
    match result {
        Ok(v) => {
            publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": v })).into_response()
        }
        Err(e) => bad(e),
    }
}
