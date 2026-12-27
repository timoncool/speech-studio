//! Маршруты библиотеки голосов: список с карточками, фото, транскрипт рефа, импорт файлов и архивов, экспорт,
//! очистка голоса и распознавание транскрипта задачами очереди.

use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};

use axum::extract::{Multipart, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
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
            let snapshot = lib::read_lock(dir, &voice.name).and_then(|_guard| {
                let _visible = lib::published(dir, &voice.name)?;
                lib::versioned(dir, &voice.name)
            });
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

/// GET /voices/sample?name=&original=1&rev=&profile=1 — запись или её первые 12 секунд с Range.
pub async fn sample(
    State(st): State<AppState>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    sample_response(&st.voices_dir, req, crate::audio::media::slice_window).await
}

#[derive(serde::Deserialize)]
struct SampleQuery {
    name: String,
    original: Option<String>,
    rev: Option<String>,
    profile: Option<String>,
}

enum Sample {
    Live { path: PathBuf, _lock: std::fs::File },
    Profile { path: PathBuf, _work: tempfile::TempDir },
}

async fn sample_response(
    dir: &Path, req: axum::http::Request<axum::body::Body>,
    slice: impl FnOnce(&Path, &Path, f64, f64, u32) -> Result<(), String> + Send + 'static,
) -> Response {
    let dir = dir.to_owned();
    let uri = req.uri().clone();
    let prepared = joined(tokio::task::spawn_blocking(move || {
        let Query(query) = Query::<SampleQuery>::try_from_uri(&uri).map_err(|e| bad(e.to_string()))?;
        prepare_sample(&dir, query, slice)
    }).await);
    let mut response = match prepared {
        Ok(Ok(sample)) => {
            // ServeFile открывает дескриптор до возврата ответа. Дальше ни замок, ни путь уже не нужны.
            let path = match &sample {
                Sample::Live { path, .. } | Sample::Profile { path, .. } => path,
            };
            crate::app::serve_file_range(path, req, None).await
        }
        Ok(Err(response)) | Err(response) => response,
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn reject_link(path: &Path) -> Result<(), Response> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(bad(e.to_string())),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT включает и junction, не только символьные ссылки.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(bad(t!("voices-bad-name")));
        }
    }
    if metadata.is_symlink() {
        return Err(bad(t!("voices-bad-name")));
    }
    Ok(())
}

fn sample_source(dir: &Path, name: &str, original: bool) -> Result<(std::fs::File, PathBuf), Response> {
    let locate = || -> Result<Option<PathBuf>, Response> {
        if original {
            reject_link(&dir.join(".originals"))?;
            Ok(lib::original_path(dir, name))
        } else {
            Ok(lib::audio_path(dir, name))
        }
    };
    // lock создаёт .work и файл блокировки даже для отсутствующего голоса.
    if locate()?.is_none() {
        return Err(missing(name));
    }
    let work = dir.join(lib::WORK);
    reject_link(&work)?;
    reject_link(&work.join(format!("{name}.lock")))?;
    reject_link(&work.join(format!("{name}.pending")))?;
    let guard = lib::read_lock(dir, name).map_err(bad)?;
    let _visible = lib::published(dir, name).map_err(bad)?;
    let path = locate()?.ok_or_else(|| bad(lib::CHANGED))?;
    reject_link(&path)?;
    let resolved = path.canonicalize().map_err(|e| bad(e.to_string()))?;
    if resolved.parent() != path.parent() || resolved.file_stem() != path.file_stem() {
        return Err(bad(t!("voices-bad-name")));
    }
    Ok((guard, resolved))
}

fn prepare_sample(
    dir: &Path, query: SampleQuery,
    slice: impl FnOnce(&Path, &Path, f64, f64, u32) -> Result<(), String>,
) -> Result<Sample, Response> {
    use crate::audio::wavio;
    const RATE: u32 = 16_000;
    const SECONDS: usize = 12;

    let name = lib::check_name(&query.name).map_err(bad)?;
    if name != query.name {
        return Err(bad(t!("voices-bad-name")));
    }
    let expected = match query.rev.as_deref() {
        None => None,
        Some(s) if s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) => Some(s.to_ascii_lowercase()),
        Some(s) if s.len() <= 20 && s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u64>().is_ok() => None,
        _ => return Err(bad("invalid audio revision")),
    };
    let original = query.original.as_deref() == Some("1");
    let dir = match dir.canonicalize() {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing(&name)),
        Err(e) => return Err(bad(e.to_string())),
    };
    let (guard, path) = sample_source(&dir, &name, original)?;
    if query.profile.as_deref() != Some("1") {
        if let Some(expected) = expected {
            if lib::audio_revision(&path).map_err(bad)? != expected {
                return Err(bad(lib::CHANGED));
            }
        }
        return Ok(Sample::Live { path, _lock: guard });
    }

    let work = tempfile::tempdir().map_err(|e| bad(e.to_string()))?;
    let source = work.path().join("source").with_extension(path.extension().expect("audio extension"));
    let length = std::fs::copy(&path, &source).map_err(|e| bad(e.to_string()))?;
    drop(guard);
    let revision = lib::audio_revision(&source).map_err(bad)?;
    if expected.is_some_and(|value| value != revision) {
        return Err(bad(lib::CHANGED));
    }
    if length == 0 {
        return Err(bad(t!("voice-ref-invalid")));
    }
    let window = work.path().join("window.wav");
    slice(&source, &window, 0.0, SECONDS as f64, RATE).map_err(bad)?;
    let (samples, rate) = wavio::read_mono_f32_head(&window, RATE as usize * SECONDS).map_err(bad)?;
    if rate != RATE || samples.is_empty() || samples.iter().any(|sample| !sample.is_finite()) {
        return Err(bad(t!("voice-ref-invalid")));
    }
    std::fs::write(&window, wavio::encode_wav(&samples, RATE as i32, 1)).map_err(|e| bad(e.to_string()))?;
    let (_guard, current) = sample_source(&dir, &name, original).map_err(|response| {
        if response.status() == StatusCode::NOT_FOUND { bad(lib::CHANGED) } else { response }
    })?;
    if lib::audio_revision(&current).map_err(bad)? != revision {
        return Err(bad(lib::CHANGED));
    }
    Ok(Sample::Profile { path: window, _work: work })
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
    match joined(tokio::task::spawn_blocking(move || {
        let _namespace = lib::namespace_access(&p.voices_dir)?;
        voice_jobs::design_keep(&p, &id, k, &name, &description, &sample, if lang.is_empty() { "auto" } else { &lang })
    }).await) {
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
        let _namespace = lib::namespace_access(&dir)?;
        let _guard = lib::lock(&dir, &name)?;
        let _visible = lib::published(&dir, &name)?;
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
    photo_response(&st.voices_dir, &name, req).await
}

async fn photo_response(dir: &Path, name: &str, req: axum::http::Request<axum::body::Body>) -> Response {
    if name.is_empty() || lib::photo_path(dir, name).is_none() {
        return refuse(StatusCode::NOT_FOUND, "no_photo", name);
    }
    let _bundle = match lib::read_lock(dir, name) {
        Ok(guard) => guard,
        Err(error) => return bad(error),
    };
    match lib::photo_path(dir, name) {
        Some(p) => {
            let _visible = match lib::published(dir, name) {
                Ok(guard) => guard,
                Err(error) => return bad(error),
            };
            crate::app::serve_file_range(&p, req, None).await
        }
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
    match joined(tokio::task::spawn_blocking(move || {
        let _namespace = lib::namespace_access(&dir)?;
        crate::app::rename_voice(&app, &from, &to).map(|_| listing(&dir))
    }).await) {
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
        let _namespace = lib::namespace_access(&dir)?;
        for name in &names {
            lib::audio_path(&dir, name).ok_or_else(|| t!("voice-missing", name = name.clone()))?;
        }
        lib::delete_many(&dir, names.iter().map(String::as_str))?;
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

const MAX_WORD_BYTES: usize = 256 * 1024;

fn validate_timings(reader: impl Read) -> Result<(), String> {
    struct WordList;
    impl<'de> serde::de::Visitor<'de> for WordList {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an array of word timings")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while let Some(word) = seq.next_element::<crate::voices::ref_pick::Word>()? {
                if word.word.len() > MAX_WORD_BYTES {
                    return Err(serde::de::Error::custom("voice metadata too large: word timings"));
                }
            }
            Ok(())
        }
    }
    let mut json = serde_json::Deserializer::from_reader(reader);
    serde::Deserializer::deserialize_seq(&mut json, WordList)
        .and_then(|_| json.end()).map_err(|e| e.to_string())
}

// Exporting loose files must not initialize the library. Every archive writer
// creates the persistent lock directory before touching a live name. If that
// transition races an unlocked read, discard the private ZIP rather than
// returning a bundle that might span two owners of the name.
fn with_export_bundle<T>(dir: &Path, name: &str, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if lib::check_name(name)? != name {
        return Err(t!("voices-bad-name"));
    }
    let initialized = || dir.join(lib::WORK).try_exists().map_err(|e| e.to_string());
    let guard = initialized()?.then(|| lib::read_lock(dir, name)).transpose()?;
    let result = read();
    if guard.is_none() && initialized()? {
        return Err(lib::CHANGED.into());
    }
    result
}

/// Архив выбранных голосов со всеми их файлами (звук, транскрипт, карточка, фото).
pub fn export_zip(dir: &Path, names: &[String]) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut write_bundle = |name: &String| -> Result<(), String> {
            let audio = lib::audio_path(dir, name).ok_or_else(|| t!("voice-missing", name = name.clone()))?;
            let _visible = lib::published(dir, name)?;
            if !audio.is_file() {
                return Err(lib::CHANGED.into());
            }
            let exts: Vec<&str> = lib::AUDIO_EXTS.iter().chain(lib::PHOTO_EXTS.iter()).chain(["txt", "json", "words.json"].iter()).copied().collect();
            for ext in exts {
                let p = dir.join(format!("{name}.{ext}"));
                if !p.is_file() {
                    if ext == "txt" {
                        if let Some(text) = lib::read_transcript(dir, name) {
                            super::checked_zip::check_sidecar(&format!("{name}.txt"), text.len() as u64, false)?;
                            zip.start_file(format!("{name}.txt"), opts).map_err(|e| e.to_string())?;
                            zip.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
                        }
                    }
                    continue;
                }
                let entry = format!("{name}.{ext}");
                let mut input = std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                zip.start_file(entry.as_str(), opts).map_err(|e| e.to_string())?;
                if matches!(ext, "json" | "txt" | "words.json") {
                    let size = input.metadata().map_err(|e| e.to_string())?.len();
                    super::checked_zip::check_sidecar(&entry, size, false)?;
                    let mut bytes = Vec::new();
                    input.take(size + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                    if bytes.len() as u64 != size {
                        return Err(lib::CHANGED.into());
                    }
                    super::checked_zip::check_sidecar(&entry, size, bytes.iter().all(u8::is_ascii_whitespace))?;
                    if ext == "words.json" && bytes.len() > MAX_WORD_BYTES {
                        validate_timings(bytes.as_slice()).map_err(|e| format!("{entry}: {e}"))?;
                    }
                    zip.write_all(&bytes).map_err(|e| e.to_string())?;
                } else {
                    std::io::copy(&mut input, &mut zip).map_err(|e| format!("{entry}: {e}"))?;
                }
            }
            Ok(())
        };
        for name in names {
            with_export_bundle(dir, name, || write_bundle(name))?;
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
    import_zip_mapped_reader(dir, std::io::Cursor::new(bytes))
}

pub(crate) fn import_zip_mapped_reader<R: Read + Seek>(
    dir: &Path, reader: R,
) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    let (mapping, gate) = import_zip_with(dir, reader, |added, same| {
        let gate = (!added.is_empty()).then(|| lib::project_publication(dir)).transpose()?;
        Ok(((added, same), gate))
    })?;
    drop(gate);
    Ok(mapping)
}

pub(crate) fn import_zip_with<R: Read + Seek, T>(
    dir: &Path, reader: R, finish: impl FnOnce(Vec<(String, String)>, Vec<String>) -> Result<T, String>,
) -> Result<T, String> {
    use std::collections::BTreeMap;
    use super::checked_zip::{CheckedZip, portable_keys};
    #[derive(Default)]
    struct Bundle {
        files: BTreeMap<String, (PathBuf, u64)>,
        variant: bool,
        transcript: Option<blake3::Hash>,
    }

    fn card_at(path: &Path) -> Result<lib::VoiceCard, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        serde_json::from_reader(BufReader::new(file)).map_err(|e| e.to_string())
    }

    let mut archive = CheckedZip::new(reader)?;
    let stage = super::checked_zip::private_stage(None)?;
    let mut groups = BTreeMap::<String, Bundle>::new();
    for (index, (entry, owner, ext)) in archive.voice_entries()?.into_iter().enumerate() {
        let stem = owner.as_str();
        let path = stage.path().join(index.to_string());
        let output = std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
        let size = archive.copy_voice(&entry, output)?;
        let bundle = groups.entry(stem.to_owned()).or_default();
        if bundle.files.contains_key(&ext) {
            return Err(format!("damaged or duplicate voice entry: {entry}"));
        }
        match ext.as_str() {
            "json" => {
                let card = card_at(&path).map_err(|e| format!("{entry}: {e}"))?;
                bundle.variant = !card.variant_of.is_empty();
                if bundle.variant && card.variant.is_empty() {
                    return Err(format!("{stem}: invalid variant"));
                }
            }
            "txt" => bundle.transcript = lib::transcript_digest(&path)?,
            "words.json" => {
                let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
                validate_timings(BufReader::new(file)).map_err(|e| format!("{entry}: {e}"))?;
            }
            e if lib::AUDIO_EXTS.contains(&e) || lib::PHOTO_EXTS.contains(&e) => {}
            _ => return Err(format!("unknown voice entry: {entry}")),
        }
        bundle.files.insert(ext, (path, size));
    }
    if groups.is_empty() {
        return Err("empty voice archive".into());
    }
    let mut order = Vec::new();
    for (stem, bundle) in &groups {
        let mut candidates = bundle.files.iter().filter(|(ext, _)| lib::AUDIO_EXTS.contains(&ext.as_str()));
        let (_, (audio, size)) = candidates.next().ok_or_else(|| format!("{stem}: no audio"))?;
        if *size == 0 || candidates.next().is_some()
            || bundle.files.keys().filter(|ext| lib::PHOTO_EXTS.contains(&ext.as_str())).count() > 1 {
            return Err(format!("{stem}: ambiguous or empty voice files"));
        }
        order.push((stem.clone(), bundle, audio, *size));
    }
    // A matching voice may be provisional until its importing project is published.
    // Serialize lookup through finish (including rollback) with the library's file locks.
    let _batch = lib::lock(dir, lib::ARCHIVE_LOCK)?;
    lib::recover_publication(dir)?;
    let (occupied, audio_stems) = lib::occupied_names(dir)?;
    let ambiguous = super::checked_zip::ambiguous_slots(audio_stems.iter().map(String::as_str));
    let mut reserved = occupied.clone();
    reserved.extend(groups.keys().flat_map(|stem| portable_keys(&lib::sanitize(stem))));
    let mut targets = BTreeMap::<String, String>::new();
    let mut same = Vec::new();
    let mut reused = BTreeMap::new();
    let mut external_parents = std::collections::BTreeSet::new();
    order.sort_by_key(|(_, bundle, _, _)| bundle.variant);
    for (stem, bundle, audio, size) in order {
        let name = lib::sanitize(&stem);
        let mut card = bundle.files.get("json").map(|(path, _)| card_at(path)).transpose()?.unwrap_or_default();
        let parent = &mut card.variant_of;
        if !parent.is_empty() {
            if groups.get(parent).is_some_and(|group| group.variant) {
                return Err(format!("{stem}: invalid variant"));
            }
            if let Some(target) = targets.get(parent) {
                if target.as_str() != parent.as_str() {
                    parent.clone_from(target);
                    let path = &bundle.files["json"].0;
                    let input = std::fs::File::open(path).map_err(|e| e.to_string())?;
                    let mut original: Value = serde_json::from_reader(BufReader::new(input)).map_err(|e| e.to_string())?;
                    if let Some(object) = original.as_object_mut() {
                        object.insert("variant_of".into(), Value::String(target.clone()));
                    } else {
                        original = serde_json::to_value(&card).map_err(|e| e.to_string())?;
                    }
                    let output = std::fs::File::create(path).map_err(|e| e.to_string())?;
                    serde_json::to_writer(output, &original).map_err(|e| e.to_string())?;
                }
            } else if external_parents.insert(parent.clone()) {
                let _guard = lib::read_lock(dir, parent)?;
                let _visible = lib::published(dir, parent)?;
                if !audio_stems.contains(parent.as_str()) || lib::audio_path(dir, parent).is_none()
                    || !lib::read_card(dir, parent)?.variant_of.is_empty() {
                    return Err(format!("{stem}: missing variant parent {parent}"));
                }
                lib::check_reuse(dir, parent, &ambiguous)?;
                let revision = lib::voice_revision(dir, parent)?;
                if reused.insert(parent.clone(), revision.clone()).is_some_and(|old| old != revision) {
                    return Err(lib::CHANGED.into());
                }
            }
        }
        let _guard = lib::read_lock(dir, &name)?;
        let existing = audio_stems.contains(&name);
        let _visible = existing.then(|| lib::published(dir, &name)).transpose()?;
        // Windows can open Anna.wav as anna.wav, but project renames use exact strings.
        let target = if existing
            && lib::matches_reference(dir, &name, audio, size, bundle.transcript, &card)? {
            lib::check_reuse(dir, &name, &ambiguous)?;
            reused.insert(name.clone(), lib::voice_revision(dir, &name)?);
            same.push(stem.clone());
            name
        } else if portable_keys(&name).iter().any(|key| occupied.contains(key)) || lib::audio_path(dir, &name).is_some() {
            reserved.extend(portable_keys(&name));
            lib::available_name(&name, &reserved)
        } else {
            name
        };
        reserved.extend(portable_keys(&target));
        targets.insert(stem, target);
    }
    same.sort();
    let mut added = Vec::new();
    let mut commits = Vec::new();
    for (stem, bundle) in groups {
        if same.binary_search(&stem).is_ok() {
            continue;
        }
        let target = &targets[&stem];
        let files = bundle.files.iter().map(|(ext, (path, size))| {
            let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let size = if ext == "json" { file.metadata().map_err(|e| e.to_string())?.len() } else { *size };
            Ok((ext.as_str(), file, size))
        });
        commits.push(lib::prepare_import(dir, target, files)?);
        added.push((stem, target.clone()));
    }
    lib::commit_imports(dir, commits, |mut installed| {
        installed.extend(reused);
        with_voice_revisions(dir, installed, || finish(added, same))
    })
}

fn with_voice_revisions<T>(
    dir: &Path, revisions: std::collections::BTreeMap<String, String>, finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    // Keep ordinary transaction locks for small sets. For larger sets
    // exclude bundle moves during the final scan instead of retaining an
    // unbounded number of handles. The caller already excludes creations.
    let moves = (revisions.len() > 64).then(|| lib::lock(dir, lib::BUNDLE_MOVES)).transpose()?;
    let mut pins = Vec::new();
    for (name, revision) in revisions {
        let guard = lib::read_lock(dir, &name)?;
        if lib::installed_revision(dir, &name)? != revision {
            return Err(lib::CHANGED.into());
        }
        if moves.is_none() {
            pins.push(guard);
        }
    }
    finish()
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
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use crate::audio::wavio;
    use ref_selection::tests::{convert_wav, cut_wav, fixture, selected};

    async fn request_sample(
        dir: &Path, query: &str, range: Option<&str>,
        slice: impl FnOnce(&Path, &Path, f64, f64, u32) -> Result<(), String> + Send + 'static,
    ) -> Response {
        let mut request = Request::builder().uri(format!("/voices/sample?{query}"));
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        let response = sample_response(dir, request.body(Body::empty()).unwrap(), slice).await;
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        response
    }

    async fn recording(dir: &Path, query: &str, range: Option<&str>) -> Response {
        request_sample(dir, query, range, |_, _, _, _, _| panic!("unexpected decoder")).await
    }

    async fn assert_changed(response: Response) {
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({
            "error": lib::CHANGED, "detail": t!("voice-source-changed"),
        }));
    }

    #[tokio::test]
    async fn missing_sample_does_not_create_a_library_or_lock_files() {
        async fn assert_missing_samples(dir: &Path) {
            for query in [
                "name=A", "name=A&rev=0", "name=A&original=1&rev=0",
                "name=A&profile=1", "name=B&original=1",
            ] {
                let response = recording(dir, query, None).await;
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{query}");
                let body = to_bytes(response.into_body(), 4096).await.unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["error"], "voice_missing");
            }
        }

        let profile = tempfile::tempdir().unwrap();
        let dir = profile.path().join("voices");
        assert_missing_samples(&dir).await;
        assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 0);

        std::fs::create_dir(&dir).unwrap();
        assert_missing_samples(&dir).await;
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        let work = dir.join(lib::WORK);
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("B.snapshot"), b"receipt").unwrap();
        let wav = wavio::encode_wav(&[0.1; 800], 8000, 1);
        std::fs::write(dir.join("B.wav"), &wav).unwrap();
        assert_missing_samples(&dir).await;
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 1);
        assert_eq!(std::fs::read(work.join("B.snapshot")).unwrap(), b"receipt");
        assert_eq!(std::fs::read(dir.join("B.wav")).unwrap(), wav);
    }

    #[tokio::test]
    async fn sample_serves_exact_names_and_byte_ranges_without_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let name = "RU_MALE_Zadornov(koncert)";
        let wav = wavio::encode_wav(&[0.25; 800], 8000, 1);
        let other = wavio::encode_wav(&[-0.25; 800], 8000, 1);
        std::fs::write(dir.join(format!("{name}.wav")), &wav).unwrap();
        std::fs::write(dir.join(format!("{}.wav", lib::sanitize(name))), &other).unwrap();
        std::fs::write(dir.join("Анна.wav"), &other).unwrap();
        for suffix in ["", "&rev=0", "&rev=1644", "&rev=18446744073709551615"] {
            let response = recording(dir, &format!("name={name}{suffix}"), None).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
            assert_eq!(response.headers()[header::CONTENT_LENGTH], wav.len().to_string());
            assert!(response.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("audio/"));
            assert_eq!(to_bytes(response.into_body(), 4096).await.unwrap(), wav);
        }
        let response = recording(dir, "name=%D0%90%D0%BD%D0%BD%D0%B0", None).await;
        assert_eq!(to_bytes(response.into_body(), 4096).await.unwrap(), other);
        let query = format!("name={name}");
        let response = recording(dir, &query, Some("bytes=805-913")).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes 805-913/{}", wav.len()));
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "109");
        assert_eq!(&to_bytes(response.into_body(), 109).await.unwrap()[..], &wav[805..914]);
        let response = recording(dir, &query, Some("bytes=9999-")).await;
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes */{}", wav.len()));
        for absent in ["name=missing", &format!("{query}&original=1")] {
            assert_eq!(recording(dir, absent, None).await.status(), StatusCode::NOT_FOUND);
        }
        for invalid in ["", "name=", "name=../A", "name=..%5CA", "name=C%3AA", &format!("name=+{name}"), &format!("{query}%20")] {
            assert_eq!(recording(dir, invalid, None).await.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sample_refuses_linked_audio_and_redirected_originals() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let voice = outside.path().join("A.wav");
        std::fs::write(&voice, wavio::encode_wav(&[0.1; 64], 16000, 1)).unwrap();
        symlink(&voice, tmp.path().join("A.wav")).unwrap();
        symlink(outside.path(), tmp.path().join(".originals")).unwrap();
        for query in ["name=A", "name=A&original=1", "name=A&profile=1", "name=A&original=1&profile=1"] {
            assert_eq!(recording(tmp.path(), query, None).await.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn sample_revision_pins_the_open_file_across_equal_size_replacements() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("A.wav");
        wavio::write_mono_f32(&path, &[0.2; 800], 8000).unwrap();
        let before = std::fs::read(&path).unwrap();
        let rev = lib::audio_revision(&path).unwrap();
        let query = format!("name=A&rev={}", rev.to_ascii_uppercase());
        for invalid in ["", "1.0", "-1", "%2B1", "18446744073709551616", &"a".repeat(40), &"0".repeat(63),
                        &"f".repeat(65), &"g".repeat(64), "bad&rev=0"] {
            let response = recording(dir, &format!("name=A&rev={invalid}"), None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{invalid}");
        }
        assert_changed(recording(dir, &format!("name=A&rev={}", "0".repeat(64)), None).await).await;
        let guard = lib::lock(dir, "A").unwrap();
        assert_changed(recording(dir, &query, None).await).await;
        drop(guard);

        let replace = || {
            let source = lib::Snapshot::capture(dir, "A", None).unwrap();
            let input = source.audio.clone();
            source.replace_audio("A", &input, true, |_, dst| {
                wavio::write_mono_f32(dst, &[-0.2; 800], 8000)
            }, |_| unreachable!())
        };
        let pending = prepare_sample(dir, SampleQuery {
            name: "A".into(), rev: Some(rev.clone()), original: None, profile: None,
        }, |_, _, _, _, _| unreachable!()).unwrap();
        assert_eq!(replace().unwrap_err(), lib::CHANGED);
        drop(pending);
        let opened = recording(dir, &query, Some("bytes=256-511")).await;
        assert_eq!(opened.status(), StatusCode::PARTIAL_CONTENT);
        let updated = replace().unwrap();
        let after = std::fs::read(&path).unwrap();
        assert_eq!(before.len(), after.len());
        assert_ne!(updated["audio_revision"], rev);
        assert_eq!(&to_bytes(opened.into_body(), 256).await.unwrap()[..], &before[256..512]);
        assert_changed(recording(dir, &query, None).await).await;
        assert_changed(recording(dir, &format!("{query}&profile=1"), None).await).await;
        let current = format!("name=A&rev={}", updated["audio_revision"].as_str().unwrap());
        assert_eq!(to_bytes(recording(dir, &current, None).await.into_body(), 4096).await.unwrap(), after);
    }

    fn copy_window(src: &Path, dst: &Path, start: f64, end: f64, rate: u32) -> Result<(), String> {
        assert_eq!((start, end, rate), (0.0, 12.0, 16_000));
        assert_eq!(dst.extension().unwrap(), "wav");
        convert_wav(src, dst).map(|_| ())
    }

    #[tokio::test]
    async fn sample_uses_each_selected_recording_not_the_bundle_or_word_timings() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let found = selected(&p, "current");
        let first = &found["candidates"][0];
        let request = json!({
            "name":"A", "start":first["start"], "end":first["end"],
            "source":found["source"], "expected_revision":found["revision"],
        });
        assert_eq!(apply_reference(&p, &request, convert_wav, cut_wav, |_| true).status(), StatusCode::OK);
        let current = selected(&p, "current");
        let original = selected(&p, "original");
        assert_eq!(current["source"], "current");
        assert_eq!(original["source"], "original");
        assert_eq!(original["audio_revision"], found["audio_revision"]);
        assert_eq!(current["audio_revision"], listing(dir)["voices"][0]["audio_revision"]);
        assert_ne!(original["audio_revision"], current["audio_revision"]);
        let bundle = lib::voice_revision(dir, "A").unwrap();
        for (selection, other) in [(&current, &original), (&original, &current)] {
            let (folder, query) = if selection["source"] == "original" {
                (dir.join(".originals"), "name=A&original=1")
            } else {
                (dir.to_owned(), "name=A")
            };
            let path = folder.join("A.wav");
            let audio = std::fs::read(&path).unwrap();
            for wrong in [other["audio_revision"].as_str().unwrap(), selection["revision"].as_str().unwrap(), &bundle] {
                assert_changed(recording(dir, &format!("{query}&rev={wrong}"), None).await).await;
            }
            let pinned = format!("{query}&rev={}", selection["audio_revision"].as_str().unwrap());
            let response = recording(dir, &pinned, Some("bytes=600-729")).await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes 600-729/{}", audio.len()));
            assert_eq!(&to_bytes(response.into_body(), 130).await.unwrap()[..], &audio[600..730]);
            std::fs::remove_file(folder.join("A.words.json")).unwrap();
            let response = recording(dir, &pinned, None).await;
            assert_eq!(to_bytes(response.into_body(), audio.len()).await.unwrap(), audio);
            lib::write_transcript(&folder, "A", "edited").unwrap();
            let response = recording(dir, &pinned, None).await;
            assert_eq!(to_bytes(response.into_body(), audio.len()).await.unwrap(), audio);
            let profile = request_sample(dir, &format!("{pinned}&profile=1"), None, copy_window).await;
            assert_eq!(profile.status(), StatusCode::OK);
            let expected = wavio::encode_wav(&wavio::read_mono_f32(&path).unwrap().0, 16000, 1);
            assert_eq!(to_bytes(profile.into_body(), expected.len()).await.unwrap(), expected);
        }
        assert!(!dir.join(".originals/.work").exists());
    }

    #[tokio::test]
    async fn profile_caps_pcm_and_ranges_the_temporary_wav_not_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut audio = vec![0.25; 192_000];
        let expected = wavio::encode_wav(&audio, 16000, 1);
        audio.extend_from_slice(&[-0.5; 100]);
        wavio::write_mono_f32(&dir.join("A.wav"), &audio, 16000).unwrap();
        let query = "name=A&profile=1&rev=0";
        let (send, paths) = std::sync::mpsc::channel();
        let response = request_sample(dir, query, None, move |src, dst, start, end, rate| {
            send.send((src.to_owned(), dst.to_owned())).unwrap();
            copy_window(src, dst, start, end, rate)
        }).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "384044");
        assert_eq!(to_bytes(response.into_body(), expected.len()).await.unwrap(), expected);
        let (src, dst) = paths.try_recv().unwrap();
        assert!(!src.exists() && !dst.exists());
        let response = request_sample(dir, query, Some("bytes=384000-"), copy_window).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 384000-384043/384044");
        assert_eq!(&to_bytes(response.into_body(), 44).await.unwrap()[..], &expected[384000..]);
        let response = request_sample(dir, query, Some("bytes=384044-"), copy_window).await;
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */384044");
    }

    #[tokio::test]
    async fn profile_rejects_invalid_windows_and_rechecks_the_unlocked_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("A.wav");
        let query = "name=A&profile=1";
        std::fs::write(&path, []).unwrap();
        assert_eq!(recording(dir, query, None).await.status(), StatusCode::BAD_REQUEST);
        wavio::write_mono_f32(&path, &[0.2; 800], 16000).unwrap();
        for (samples, rate) in [(vec![], 16000), (vec![f32::NAN], 16000), (vec![0.1], 8000)] {
            let response = request_sample(dir, query, None, move |_, dst, _, _, _| {
                wavio::write_mono_f32(dst, &samples, rate)
            }).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        let (send, paths) = std::sync::mpsc::channel();
        let response = request_sample(dir, query, None, move |src, dst, _, _, _| {
            std::fs::write(dst, b"partial").unwrap();
            send.send((src.to_owned(), dst.to_owned())).unwrap();
            Err("codec failed".into())
        }).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["detail"], "codec failed");
        let (src, dst) = paths.try_recv().unwrap();
        assert!(!src.exists() && !dst.exists());

        std::fs::create_dir(dir.join(".originals")).unwrap();
        let original = dir.join(".originals/A.wav");
        std::fs::copy(&path, &original).unwrap();
        for (live, suffix) in [(path, ""), (original, "&original=1")] {
            let before = std::fs::read(&live).unwrap();
            let root = dir.to_owned();
            let rev = lib::audio_revision(&live).unwrap();
            let pinned = format!("{query}{suffix}&rev={rev}");
            let (send, paths) = std::sync::mpsc::channel();
            let response = request_sample(dir, &pinned, None, move |src, dst, start, end, rate| {
                let _guard = lib::lock(&root, "A").unwrap();
                wavio::write_mono_f32(&live, &[0.4; 800], 16000)?;
                assert_eq!(std::fs::read(src).unwrap(), before);
                send.send((src.to_owned(), dst.to_owned())).unwrap();
                copy_window(src, dst, start, end, rate)
            }).await;
            assert_changed(response).await;
            let (src, dst) = paths.try_recv().unwrap();
            assert!(!src.exists() && !dst.exists());
        }
        assert!(!dir.join(".originals/.work").exists());
    }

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
    fn unicode_path_cannot_hide_an_original_duplicate() {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        out.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(b"first").unwrap();
        // Reserve the same number of bytes as the original name and Unicode Path field together.
        const PLACEHOLDER: &[u8; 21] = b"second-voice-name.wav";
        out.start_file("second-voice-name.wav", zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(b"second").unwrap();
        let mut bytes = out.finish().unwrap().into_inner();
        let mut original = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let entry = original.by_index(1).unwrap();
        let offsets = [(entry.header_start(), 30, 26), (entry.central_header_start(), 46, 28)];
        drop(entry);
        drop(original);
        for (offset, header, field) in offsets {
            let start = offset as usize;
            let pos = start + header;
            assert_eq!(&bytes[pos..pos + PLACEHOLDER.len()], PLACEHOLDER);
            let len = start + field;
            let extra = u16::from_le_bytes([bytes[len + 2], bytes[len + 3]]);
            bytes[len..len + 2].copy_from_slice(&5u16.to_le_bytes());
            bytes[len + 2..len + 4].copy_from_slice(&(extra + 16).to_le_bytes());
            // Field 0x7075, version 1, CRC32 of A.wav, UTF-8 replacement Aé.wav.
            bytes[pos..pos + PLACEHOLDER.len()].copy_from_slice(b"A.wav\x75\x70\x0c\x00\x01\xd3\xae\x62\x77A\xc3\xa9.wav");
        }
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(archive.len(), 2);
        archive.validate_header_consistency().unwrap();
        assert!(archive.by_name("Aé.wav").is_ok());
        let dest = tempfile::tempdir().unwrap();
        assert!(import_zip(dest.path(), &bytes).is_err());
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
    }

    #[test]
    fn late_conflict_and_project_failure_roll_back_only_our_imports() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let prepare = |name| {
            let files = [Ok(("wav", &b"audio"[..], 5)), Ok(("jpg", &b"photo"[..], 5))];
            lib::prepare_import(dir, name, files.into_iter()).unwrap()
        };
        let imports = vec![prepare("First"), prepare("Last")];
        std::fs::write(dir.join("Last.wav"), b"concurrent").unwrap();
        assert_eq!(lib::commit_imports(dir, imports, |_| Ok(())).unwrap_err(), lib::CHANGED);
        assert!(!dir.join("First.wav").exists() && !dir.join("First.jpg").exists());
        assert_eq!(std::fs::read(dir.join("Last.wav")).unwrap(), b"concurrent");
        let result: Result<(), String> = lib::commit_imports(dir, vec![prepare("First")], |_| Err("save".into()));
        assert_eq!(result.unwrap_err(), "save");
        assert!(!dir.join("First.wav").exists() && !dir.join("First.jpg").exists());
    }

    #[test]
    fn an_uncounted_central_header_is_not_an_archive_comment() {
        let tmp = tempfile::tempdir().unwrap();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"audio").unwrap();
        let mut bytes = zip.finish().unwrap().into_inner();
        let mut end = bytes.split_off(bytes.len() - 22);
        assert_eq!(&end[..4], b"PK\x05\x06");
        let start = u32::from_le_bytes(end[16..20].try_into().unwrap()) as usize;
        bytes.extend_from_within(start..);
        end[12..16].copy_from_slice(&((bytes.len() - start) as u32).to_le_bytes());
        bytes.extend(end);
        assert!(import_zip(tmp.path(), &bytes).is_err());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn another_import_cannot_reuse_a_provisional_voice() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"audio").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let result: Result<(), String> = import_zip_with(dir, std::io::Cursor::new(&bytes), |_, _| {
            assert!(dir.join("A.wav").is_file());
            assert_eq!(import_zip(dir, &bytes).unwrap_err(), lib::CHANGED);
            Err("project failed".into())
        });
        assert_eq!(result.unwrap_err(), "project failed");
        assert!(!dir.join("A.wav").exists());
        assert_eq!(import_zip(dir, &bytes).unwrap().0, ["A"]);
    }

    #[test]
    fn sanitized_reuse_does_not_turn_a_variant_into_a_parent() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for name in ["P", "A"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        let variant = |parent: &str| lib::VoiceCard {
            variant_of: parent.into(), variant: "soft".into(), ..Default::default()
        };
        lib::write_card(dir, "A", &variant("P")).unwrap();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for (name, parent) in [("A!", "P"), ("Z", "A")] {
            zip.start_file(format!("{name}.wav"), opts).unwrap();
            zip.write_all(b"audio").unwrap();
            zip.start_file(format!("{name}.json"), opts).unwrap();
            serde_json::to_writer(&mut zip, &variant(parent)).unwrap();
        }
        let error = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap_err();
        assert!(error.contains("variant parent A"), "{error}");
        assert!(!dir.join("Z.wav").exists());
        assert_eq!(lib::read_card(dir, "A").unwrap(), variant("P"));
    }

    #[test]
    fn identical_audio_with_different_spelling_gets_a_distinct_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Anna.wav"), b"audio").unwrap();
        let mut archive = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        archive.start_file("anna.wav", zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(b"audio").unwrap();
        let (added, same) = import_zip_mapped_reader(dir, archive.finish().unwrap()).unwrap();
        assert!(same.is_empty());
        assert_eq!(added, [("anna".to_owned(), "anna 2".to_owned())]);
        lib::rename(dir, "Anna", "Renamed").unwrap();
        assert_eq!(std::fs::read(dir.join("anna 2.wav")).unwrap(), b"audio");
    }

    #[cfg(windows)]
    #[test]
    fn undeletable_audio_keeps_its_transcript_and_card() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let audio = dir.join("A.wav");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(dir.join("0Earlier.wav"), b"earlier").unwrap();
        std::fs::write(dir.join("A.json"), b"{}").unwrap();
        std::fs::write(dir.join("A.txt"), b"text").unwrap();
        let reader = std::fs::File::options().read(true).share_mode(1).open(&audio).unwrap();
        assert!(lib::delete(dir, "A").is_err());
        assert!(lib::delete_many(dir, ["0Earlier", "A"]).is_err());
        assert_eq!(std::fs::read(dir.join("0Earlier.wav")).unwrap(), b"earlier");
        assert_eq!(std::fs::read(dir.join("A.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read(dir.join("A.txt")).unwrap(), b"text");
        drop(reader);
        lib::delete(dir, "A").unwrap();
    }

    #[test]
    fn microphone_card_survives_an_unrelated_archive_publication() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let batch = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
        wavio::write_mono_f32(&dir.join("Mic.wav"), &[0.25; 800], 8000).unwrap();
        let card = lib::VoiceCard { source: "mic".into(), consent: "own".into(), ..Default::default() };
        std::thread::scope(|scope| {
            let (start, started) = std::sync::mpsc::channel();
            let (send, result) = std::sync::mpsc::channel();
            let expected = &card;
            scope.spawn(move || {
                start.send(()).unwrap();
                send.send(crate::voices::write_card(dir, "Mic", expected)).unwrap();
            });
            started.recv().unwrap();
            assert_eq!(result.recv_timeout(std::time::Duration::from_millis(50)), Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            drop(batch);
            result.recv().unwrap().unwrap();
        });
        assert_eq!(lib::read_card(dir, "Mic").unwrap(), card);
    }

    #[test]
    fn reused_reference_must_have_unambiguous_local_sidecars() {
        for dotted in ["A.mp3", "a.Mp3", "A.words"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            std::fs::write(dir.join("A.wav"), b"audio").unwrap();
            std::fs::write(dir.join(format!("{dotted}.wav")), b"other").unwrap();
            std::fs::write(dir.join("A.mp3.txt"), b"spoken").unwrap();
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for (name, bytes) in [("A.wav", "audio"), ("A.txt", "spoken"), ("New.wav", "new")] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes.as_bytes()).unwrap();
            }
            let error = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap_err();
            assert!(error.contains("ambiguous voice sidecar"), "{error}");
            assert!(!dir.join("New.wav").exists());
            assert_eq!(std::fs::read(dir.join("A.mp3.txt")).unwrap(), b"spoken");
        }
    }

    #[test]
    fn deleting_parents_detaches_all_variants_or_none() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (parent, variant) in [("A", "C"), ("B", "D")] {
            std::fs::write(dir.join(format!("{parent}.wav")), b"audio").unwrap();
            std::fs::write(dir.join(format!("{variant}.wav")), b"other").unwrap();
            lib::write_card(dir, variant, &lib::VoiceCard {
                variant_of: parent.into(), variant: "soft".into(), favorite: true, ..Default::default()
            }).unwrap();
        }
        let unchanged = || {
            for (parent, variant) in [("A", "C"), ("B", "D")] {
                assert_eq!(std::fs::read(dir.join(format!("{parent}.wav"))).unwrap(), b"audio");
                assert_eq!(lib::read_card(dir, variant).unwrap().variant_of, parent);
            }
        };
        let busy = lib::lock(dir, "D").unwrap();
        assert_eq!(lib::delete_many(dir, ["A", "B"]).unwrap_err(), lib::CHANGED);
        drop(busy);
        unchanged();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let reader = std::fs::File::options().read(true).share_mode(1).open(dir.join("D.json")).unwrap();
            assert!(lib::delete_many(dir, ["A", "B"]).is_err());
            drop(reader);
            unchanged();
        }
        lib::delete_many(dir, ["A", "B"]).unwrap();
        for name in ["C", "D"] {
            let card = lib::read_card(dir, name).unwrap();
            assert!(card.favorite && card.variant_of.is_empty() && card.variant.is_empty());
        }
    }

    #[test]
    fn deletion_requires_a_readable_stable_card_for_every_survivor() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["A", "B", "C"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        let card = dir.join("C.json");
        std::fs::write(&card, b"{").unwrap();
        assert!(lib::delete_many(dir, ["A", "B"]).is_err());
        assert!(lib::rename(dir, "A", "New").is_err());
        assert!(!dir.join("New.wav").exists());
        let edit = lib::lock(dir, "C").unwrap();
        std::fs::remove_file(&card).unwrap();
        assert_eq!(lib::delete_many(dir, ["A", "B"]).unwrap_err(), lib::CHANGED);
        drop(edit);
        for name in ["A", "B"] {
            assert!(dir.join(format!("{name}.wav")).is_file());
        }
    }

    #[test]
    fn loose_export_is_read_only_and_refuses_a_first_import_during_the_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("A.wav"), b"original").unwrap();
        export_zip(dir, &["A".into()]).unwrap();
        assert!(!dir.join(lib::WORK).exists());
        let result = with_export_bundle(dir, "A", || {
            let audio = std::fs::read(dir.join("A.wav")).unwrap();
            let _route = lib::namespace_access(dir)?;
            lib::delete(dir, "A")?;
            drop(_route);
            let _batch = lib::lock(dir, lib::ARCHIVE_LOCK)?;
            let files = [Ok(("wav", &b"replacement"[..], 11)), Ok(("txt", &b"new"[..], 3))];
            let prepared = lib::prepare_import(dir, "A", files.into_iter())?;
            let mut text = None;
            let failed: Result<(), String> = lib::commit_imports(dir, vec![prepared], |_| {
                text = lib::read_transcript(dir, "A");
                Err("save failed".into())
            });
            assert_eq!(failed.unwrap_err(), "save failed");
            assert_eq!(text.as_deref(), Some("new"));
            Ok((audio, text))
        });
        assert_eq!(result.unwrap_err(), lib::CHANGED);
        assert!(!dir.join("A.wav").exists());
    }

    #[test]
    fn export_and_name_recycling_require_compatible_bundle_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        let writer = lib::lock(dir, "A").unwrap();
        assert_eq!(export_zip(dir, &["A".into()]).unwrap_err(), lib::CHANGED);
        drop(writer);
        let _reader = lib::read_lock(dir, "A").unwrap();
        export_zip(dir, &["A".into()]).unwrap();
        assert_eq!(lib::delete(dir, "A").unwrap_err(), lib::CHANGED);
    }

    #[test]
    fn project_observers_wait_for_the_entire_collection() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for file in ["A.wav", "B.wav"] {
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"audio").unwrap();
        }
        let reader = zip.finish().unwrap();
        std::thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::channel();
            let gate = import_zip_with(dir, reader, |_, _| {
                let gate = lib::project_publication(dir)?;
                scope.spawn(move || send.send(listing(dir)).unwrap());
                assert_eq!(receive.recv_timeout(std::time::Duration::from_millis(50)), Err(std::sync::mpsc::RecvTimeoutError::Timeout));
                Ok(gate)
            }).unwrap();
            drop(gate);
            let payload = receive.recv().unwrap();
            assert_eq!(payload["broken"], json!([]));
            assert_eq!(payload["voices"].as_array().unwrap().len(), 2);
        });
    }

    #[test]
    fn deletion_preflights_every_requested_voice_before_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["A", "B"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
            lib::write_transcript(dir, name, "original").unwrap();
        }
        let reader = lib::lock(dir, "B").unwrap();
        for names in [["A", "B"], ["B", "A"]] {
            assert_eq!(lib::delete_many(dir, names).unwrap_err(), lib::CHANGED);
        }
        drop(reader);
        assert!(lib::delete_many(dir, ["A", "missing"]).is_err());
        for name in ["A", "B"] {
            assert_eq!(std::fs::read(dir.join(format!("{name}.wav"))).unwrap(), b"audio");
            assert_eq!(lib::read_transcript(dir, name).as_deref(), Some("original"));
        }
        lib::delete_many(dir, ["B", "A", "B"]).unwrap();
        for name in ["A", "B"] {
            assert!(lib::audio_path(dir, name).is_none());
            assert!(lib::read_transcript(dir, name).is_none());
        }
    }

    #[test]
    fn original_sidecar_ownership_precedes_sanitization() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (base, dotted, sidecar) in [
            ("A.wav", "A.mp3.wav", "A.mp3.txt"),
            ("Straẞe.wav", "STRASSE.MP3.wav", "STRASSE.MP3.txt"),
            ("A.wav", "a.Words.wav", "a.Words.json"),
        ] {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for entry in [base, dotted, sidecar] {
                zip.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(b"{}").unwrap();
            }
            let error = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap_err();
            assert!(error.contains("ambiguous voice sidecar"), "{error}");
            assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
        }
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for entry in ["A.wav", "A.mp3.txt", "B.mp3.wav", "B.mp3.txt"] {
            zip.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"reference").unwrap();
        }
        import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap();
        for name in ["A", "Bmp3"] {
            assert_eq!(lib::read_transcript(dir, name).as_deref(), Some("reference"));
        }
    }

    #[test]
    fn failed_batch_never_exports_or_selects_new_voices() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Local.wav"), b"local").unwrap();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for file in ["A.wav", "A.txt", "A.jpg"] {
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"provisional").unwrap();
        }
        let result: Result<(), String> = import_zip_with(dir, zip.finish().unwrap(), |_, _| {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    assert_eq!(lib::default_voice(dir, "auto", true).as_deref(), Some("Local"));
                    assert_eq!(lib::list(dir).0.len(), 1);
                    assert_eq!(listing(dir)["voices"][0]["name"], "Local");
                    assert_eq!(export_zip(dir, &["A".into()]).unwrap_err(), lib::CHANGED);
                    assert!(export_zip(dir, &["Local".into()]).is_ok());
                    assert!(crate::voices::audio_path(dir, "A").is_none());
                    assert!(crate::voices::read_transcript(dir, "A").is_none());
                });
            });
            Err("project failed".into())
        });
        assert_eq!(result.unwrap_err(), "project failed");
        assert_eq!(lib::default_voice(dir, "auto", true).as_deref(), Some("Local"));
        for file in ["A.wav", "A.txt", "A.jpg"] {
            assert!(!dir.join(file).exists());
        }
    }

    #[test]
    fn direct_writers_and_publication_exclude_each_other() {
        use crate::voices::record;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("A.wav");
        let reservation = record::reserve(&path).unwrap();
        assert_eq!(lib::lock(dir, lib::ARCHIVE_LOCK).unwrap_err(), lib::CHANGED);
        drop(reservation);
        let batch = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
        assert_eq!(record::reserve(&path).unwrap_err(), lib::CHANGED);
        assert_eq!(record::download_pack(dir, &|_| panic!("started download")).unwrap_err(), lib::CHANGED);
        std::fs::write(&path, b"published").unwrap();
        drop(batch);
        assert_eq!(record::reserve(&path).unwrap_err(), lib::CHANGED);
        assert_eq!(std::fs::read(path).unwrap(), b"published");
        std::fs::write(dir.join(".work/Arabic_Female.pending"), b"1").unwrap();
        assert_eq!(record::download_pack(dir, &|_| panic!("started download")).unwrap_err(), lib::CHANGED);
        assert!(!dir.join("Arabic_Female.wav").exists());
    }

    #[test]
    fn assigning_a_variant_requires_a_stable_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["A", "B"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        let revision = lib::voice_revision(dir, "B").unwrap();
        let assign = || lib::patch_card(dir, "B", &revision, &json!({"variant_of":"A", "variant":"soft"}));
        let deleting = lib::lock(dir, "A").unwrap();
        assert_eq!(assign().unwrap_err(), lib::CHANGED);
        drop(deleting);
        assign().unwrap();
        lib::delete(dir, "A").unwrap();
        assert!(lib::read_card(dir, "B").unwrap().variant_of.is_empty());
    }

    #[test]
    fn namespace_changes_cannot_move_or_delete_provisional_voices() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"audio").unwrap();
        let result: Result<(), String> = import_zip_with(dir, zip.finish().unwrap(), |_, _| {
            assert_eq!(lib::namespace_access(dir).unwrap_err(), lib::CHANGED);
            assert!(lib::list(dir).0.is_empty());
            assert_eq!(lib::default_voice(dir, "auto", false), None);
            assert_eq!(export_zip(dir, &["A".into()]).unwrap_err(), lib::CHANGED);
            assert!(crate::voices::audio_path(dir, "A").is_none());
            let p = VoicePaths { repo_root: dir.into(), models_root: dir.into(), voices_dir: dir.into() };
            let progress = |_: Value| -> () { panic!("unpublished job") };
            assert_eq!(crate::voices::transcribe_in(&p, "A", "", &progress).unwrap_err(), lib::CHANGED);
            assert_eq!(crate::voices::ensure_words(&p, "A", 1.0).unwrap_err(), lib::CHANGED);
            assert_eq!(voice_jobs::clean_expected(&p, "A", None, &progress).unwrap_err(), lib::CHANGED);
            assert_eq!(voice_jobs::denoise_expected(&p, "A", None, None, &progress).unwrap_err(), lib::CHANGED);
            assert_eq!(crate::voices::record::reserve(&dir.join("B.wav")).unwrap_err(), lib::CHANGED);
            assert_eq!(lib::rename(dir, "A", "B").unwrap_err(), lib::CHANGED);
            assert_eq!(lib::delete(dir, "A").unwrap_err(), lib::CHANGED);
            Err("save failed".into())
        });
        assert_eq!(result.unwrap_err(), "save failed");
        assert!(!dir.join("A.wav").exists() && !dir.join("B.wav").exists());
        {
            // An edit prepared before the batch must still fail at commit,
            // even when the new audio has the same revision.
            std::fs::write(dir.join("A.wav"), b"audio").unwrap();
            let snapshot = lib::Snapshot::capture(dir, "A", None).unwrap();
            std::fs::remove_file(dir.join("A.wav")).unwrap();
            let _batch = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
            let files = [Ok(("wav", &b"audio"[..], 5))];
            let prepared = lib::prepare_import(dir, "A", files.into_iter()).unwrap();
            let result: Result<(), String> = lib::commit_imports(dir, vec![prepared], |_| {
                // Individual commit has released A, but final pinning hasn't started.
                drop(lib::lock(dir, "A").unwrap());
                assert_eq!(lib::default_voice(dir, "auto", true), None);
                assert_eq!(export_zip(dir, &["A".into()]).unwrap_err(), lib::CHANGED);
                assert_eq!(sample_source(dir, "A", false).unwrap_err().status(), StatusCode::CONFLICT);
                let revision = lib::installed_revision(dir, "A")?;
                assert_eq!(lib::voice_revision(dir, "A").unwrap_err(), lib::CHANGED);
                assert_eq!(voice_jobs::transcribe_with(dir, "A", None, |_| panic!("provisional recognition")).unwrap_err(), lib::CHANGED);
                assert_eq!(lib::patch_card(dir, "A", &revision, &json!({"favorite":true})).unwrap_err(), lib::CHANGED);
                assert_eq!(lib::save_transcript(dir, "A", &revision, "edit", None, false).unwrap_err(), lib::CHANGED);
                assert_eq!(lib::commit_words(dir, "A", &revision, &[]).unwrap_err(), lib::CHANGED);
                assert_eq!(lib::write_transcript(dir, "A", "edit").unwrap_err(), lib::CHANGED);
                assert_eq!(lib::set_photo(dir, "A", b"photo", "png").unwrap_err(), lib::CHANGED);
                assert!(matches!(lib::Snapshot::capture(dir, "A", Some(&revision)), Err(e) if e == lib::CHANGED));
                let input = snapshot.audio.clone();
                let edit = snapshot.replace_audio("A", &input, true, |_, dst| {
                    std::fs::write(dst, b"edited").map_err(|e| e.to_string())
                }, |_| unreachable!());
                assert_eq!(edit.unwrap_err(), lib::CHANGED);
                assert_eq!(lib::installed_revision(dir, "A")?, revision);
                assert_eq!(lib::rename(dir, "A", "B").unwrap_err(), lib::CHANGED);
                assert_eq!(lib::delete(dir, "A").unwrap_err(), lib::CHANGED);
                Err("later commit failed".into())
            });
            assert_eq!(result.unwrap_err(), "later commit failed");
            assert!(!dir.join("A.wav").exists() && !dir.join("B.wav").exists());
        }
        std::fs::write(dir.join("A.wav"), b"local").unwrap();
        let _route = lib::namespace_access(dir).unwrap();
        assert_eq!(lib::lock(dir, lib::ARCHIVE_LOCK).unwrap_err(), lib::CHANGED);
        lib::rename(dir, "A", "B").unwrap();
        lib::delete(dir, "B").unwrap();
    }

    #[test]
    fn listening_holds_the_namespace_until_the_last_sidecar() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let batch = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
        let blocked = crate::voices::import_audio(dir, "A", &dir.join("unused"), Default::default());
        assert!(matches!(blocked, Err(e) if e == lib::CHANGED));
        drop(batch);
        let voice = crate::voices::ImportedVoice { name: "A".into(), _namespace: lib::namespace_access(dir).unwrap() };
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        crate::voices::write_transcript(dir, &voice, "spoken").unwrap();
        assert_eq!(lib::lock(dir, lib::ARCHIVE_LOCK).unwrap_err(), lib::CHANGED);
        crate::voices::write_words(dir, &voice, &[]).unwrap();
        assert_eq!(json!({"voice":voice}), json!({"voice":"A"}));
        drop(voice);
        let _batch = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
        assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("spoken"));
        assert!(lib::read_words(dir, "A").unwrap().is_empty());
    }

    #[test]
    fn pinned_reuse_keeps_the_committed_collection_readable_on_success_and_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        for name in ["Existing", "Unrelated"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in ["Existing.wav", "Added.wav"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"audio").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let full = listing(&dir);
        let brief = list_payload(&dir, true);
        for save in [false, true] {
            let result = import_zip_with(&dir, std::io::Cursor::new(&bytes), |_, same| {
                assert_eq!(same, ["Existing"]);
                assert_eq!(listing(&dir), full);
                assert_eq!(list_payload(&dir, true), brief);
                assert_eq!(lib::default_voice(&dir, "auto", false).as_deref(), Some("Existing"));
                for name in ["Existing", "Unrelated"] {
                    assert!(sample_source(&dir, name, false).is_ok());
                    assert!(export_zip(&dir, &[name.into()]).is_ok());
                }
                assert_eq!(sample_source(&dir, "Added", false).unwrap_err().status(), StatusCode::CONFLICT);
                if save { Ok(()) } else { Err("save failed".into()) }
            });
            assert_eq!(result.is_ok(), save);
            assert_eq!(lib::Snapshot::capture(&dir, "Added", None).is_ok(), save);
            assert_eq!(listing(&dir)["voices"].as_array().unwrap().len(), if save { 3 } else { 2 });
        }
    }

    #[test]
    fn publication_pins_reused_and_new_voices_and_refuses_changed_revisions() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in ["A.wav", "B.wav"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"audio").unwrap();
        }
        let revisions = import_zip_with(dir, zip.finish().unwrap(), |added, same| {
            assert_eq!(same, ["A"]);
            assert_eq!(added, [("B".into(), "B".into())]);
            let (voices, broken) = lib::list(dir);
            assert!(broken.is_empty());
            assert_eq!(voices.len(), 1);
            assert_eq!(voices[0].name, "A");
            assert_eq!(lib::default_voice(dir, "auto", false).as_deref(), Some("A"));
            assert_eq!(export_zip(dir, &["A".into(), "B".into()]).unwrap_err(), lib::CHANGED);
            assert!(export_zip(dir, &["A".into()]).is_ok());
            let mut revisions = std::collections::BTreeMap::new();
            for name in ["A", "B"] {
                assert_eq!(lib::lock(dir, name).unwrap_err(), lib::CHANGED);
                revisions.insert(name.to_owned(), lib::installed_revision(dir, name)?);
            }
            Ok(revisions)
        }).unwrap();
        for name in ["A", "B"] {
            let path = dir.join(format!("{name}.wav"));
            std::fs::write(&path, b"other").unwrap();
            let result: Result<(), String> = with_voice_revisions(dir, revisions.clone(), || panic!("stale publication"));
            assert_eq!(result.unwrap_err(), lib::CHANGED);
            std::fs::write(path, b"audio").unwrap();
        }
        let revision = lib::voice_revision(dir, "B").unwrap();
        assert_eq!(lib::list(dir).0.len(), 2);
        assert!(export_zip(dir, &["B".into()]).is_ok());
        assert!(lib::default_voice(dir, "auto", false).is_some());
        lib::save_transcript(dir, "B", &revision, "after publication", None, false).unwrap();
        assert_eq!(lib::read_transcript(dir, "B").as_deref(), Some("after publication"));
    }

    #[test]
    fn standalone_import_lists_parent_and_variant_together() {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (file, data) in [
            ("A.wav", "variant"),
            ("A.json", r#"{"variant_of":"Z","variant":"soft"}"#),
            ("Z.wav", "parent"),
        ] {
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        for initialized in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            if initialized {
                let _namespace = lib::namespace_access(dir).unwrap();
                drop(lib::project_publication(dir).unwrap());
            }
            std::thread::scope(|scope| {
                let writer = scope.spawn(|| import_zip(dir, &bytes));
                while !writer.is_finished() {
                    let (voices, broken) = lib::list(dir);
                    assert!(broken.is_empty());
                    assert!(matches!(voices.len(), 0 | 2));
                    std::thread::yield_now();
                }
                assert_eq!(writer.join().unwrap().unwrap().0, ["A", "Z"]);
            });
            assert_eq!(lib::list(dir).0.len(), 2);
        }
    }

    #[test]
    fn interrupted_batch_is_hidden_after_all_file_locks_are_released() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let imports = ["A", "B"].into_iter().map(|name| {
            lib::prepare_import(dir, name, std::iter::once(Ok(("wav", &b"audio"[..], 5)))).unwrap()
        }).collect();
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), String> = lib::commit_imports(dir, imports, |_| panic!("interrupted before save"));
        }));
        assert!(interrupted.is_err());
        let (visible, broken) = lib::list(dir);
        assert!(visible.is_empty() && broken.is_empty());
        lib::recover_publication(dir).unwrap();
        assert!(!dir.join(".work/.publishing").exists());
        for name in ["A", "B"] {
            assert!(lib::audio_path(dir, name).is_some());
            assert_eq!(lib::published(dir, name).unwrap_err(), lib::CHANGED);
        }
        assert!(lib::list(dir).0.is_empty());
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("A.wav", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"retry").unwrap();
        assert_eq!(import_zip(dir, &zip.finish().unwrap().into_inner()).unwrap().0, ["A 2"]);
        assert_eq!(std::fs::read(dir.join("A.wav")).unwrap(), b"audio");
        assert_eq!(lib::list(dir).0[0].name, "A 2");
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
    }

    #[tokio::test]
    async fn missing_photos_do_not_create_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("voices");
        for name in ["", "unknown"] {
            let response = photo_response(&dir, name, Request::new(Body::empty())).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert!(!dir.exists());
    }

    #[test]
    fn recovery_only_reserves_surviving_bundles() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let journal = dir.join(".work/.publishing");
        std::fs::create_dir_all(&journal).unwrap();
        for name in ["Removed", "Orphan"] {
            std::fs::write(journal.join(format!("{name}.pending")), b"").unwrap();
            std::fs::write(dir.join(format!(".work/{name}.pending")), b"").unwrap();
        }
        std::fs::write(dir.join("Orphan.txt"), b"owned").unwrap();
        lib::recover_publication(dir).unwrap();
        assert_eq!(lib::free_name(dir, "Removed"), "Removed");
        assert_eq!(lib::published(dir, "Orphan").unwrap_err(), lib::CHANGED);
        assert_eq!(std::fs::read(dir.join("Orphan.txt")).unwrap(), b"owned");
    }

    #[test]
    fn prepared_document_is_not_a_commit_until_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let stage = tempfile::tempdir_in(dir).unwrap();
        let source = stage.path().join("prepared-document");
        std::fs::write(&source, b"{}").unwrap();
        let import = lib::prepare_import(dir, "A", std::iter::once(Ok(("wav", &b"audio"[..], 5)))).unwrap();
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), String> = lib::commit_imports(dir, vec![import], |_| {
                let _gate = lib::project_publication(dir)?;
                crate::voices::bind_project(dir, &source)?;
                panic!("interrupted before document rename")
            });
        }));
        assert!(interrupted.is_err());
        assert!(dir.join(".work/.publishing/prepared").is_file());
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
        lib::recover_publication(dir).unwrap();
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
    }

    #[test]
    fn failed_document_rename_cannot_be_recovered_as_a_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let journal = dir.join(".work/.publishing");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join("A.pending"), b"").unwrap();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        let document = tempfile::NamedTempFile::new_in(dir).unwrap();
        let source = document.path().to_owned();
        assert!(lib::publish_document(dir, document, &dir.join("absent/project.json")).is_err());
        assert!(!source.exists());
        assert!(!journal.join("prepared").exists());
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
        lib::recover_publication(dir).unwrap();
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
    }

    #[test]
    fn recovered_publication_outlives_its_project() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let root = dir.join("book");
        std::fs::create_dir(&root).unwrap();
        let stage = tempfile::tempdir_in(dir).unwrap();
        std::fs::write(stage.path().join("project.json"), b"{}").unwrap();
        let import = lib::prepare_import(dir, "A", std::iter::once(Ok(("wav", &b"audio"[..], 5)))).unwrap();
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), String> = lib::commit_imports(dir, vec![import], |_| {
                let _gate = lib::project_publication(dir)?;
                crate::voices::bind_project(dir, &stage.path().join("project.json"))?;
                std::fs::rename(stage.path().join("project.json"), root.join("project.json")).unwrap();
                panic!("interrupted after save")
            });
        }));
        assert!(interrupted.is_err());
        std::fs::remove_file(root.join("project.json")).unwrap();
        drop(stage);
        assert_eq!(lib::list(dir).0.len(), 1);
        assert!(dir.join(".work/.publishing/committed").is_file());
        assert_eq!(lib::list(dir).0.len(), 1);
        lib::recover_publication(dir).unwrap();
        assert_eq!(lib::list(dir).0.len(), 1);
    }

    #[test]
    fn completed_edit_waits_for_dependency_scan_before_rechecking_revision() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Local.wav"), b"audio").unwrap();
        let revision = lib::voice_revision(dir, "Local").unwrap();
        let scan = lib::lock(dir, lib::BUNDLE_MOVES).unwrap();
        std::thread::scope(|scope| {
            let (send, done) = std::sync::mpsc::channel();
            scope.spawn(move || {
                send.send(lib::commit_transcript(dir, "Local", &revision, "finished", None, false)).unwrap();
            });
            let waiting = done.recv_timeout(std::time::Duration::from_millis(100));
            drop(scan);
            assert!(matches!(waiting, Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
            done.recv().unwrap().unwrap();
        });
        assert_eq!(lib::read_transcript(dir, "Local").unwrap(), "finished");
    }

    #[test]
    fn unrelated_edits_commit_while_archive_references_are_pinned() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["Local", "Pinned"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        let local = lib::voice_revision(dir, "Local").unwrap();
        let pinned = lib::voice_revision(dir, "Pinned").unwrap();
        let _archive = lib::lock(dir, lib::ARCHIVE_LOCK).unwrap();
        let revisions = std::collections::BTreeMap::from([("Pinned".into(), pinned.clone())]);
        with_voice_revisions(dir, revisions, || {
            assert_eq!(lib::commit_transcript(dir, "Pinned", &pinned, "blocked", None, false).unwrap_err(), lib::CHANGED);
            lib::commit_transcript(dir, "Local", &local, "finished", None, false)?;
            let revision = lib::voice_revision(dir, "Local")?;
            lib::patch_card(dir, "Local", &revision, &json!({"favorite":true}))?;
            Ok(())
        }).unwrap();
        assert_eq!(lib::read_transcript(dir, "Local").as_deref(), Some("finished"));
        assert!(lib::read_card(dir, "Local").unwrap().favorite);
        assert_eq!(lib::voice_revision(dir, "Pinned").unwrap(), pinned);
        assert!(!dir.join(".work/.revision-pins").exists());
    }

    #[test]
    fn surviving_committed_journal_does_not_hide_variant_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["Parent", "Child"] {
            std::fs::write(dir.join(format!("{name}.wav")), b"audio").unwrap();
        }
        lib::write_card(dir, "Child", &lib::VoiceCard {
            variant_of: "Parent".into(), variant: "soft".into(), ..Default::default()
        }).unwrap();
        let journal = dir.join(".work/.publishing");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(dir.join(".work/Child.pending"), []).unwrap();
        std::fs::write(journal.join("Child.pending"), []).unwrap();
        std::fs::write(journal.join("committed"), b"done").unwrap();
        lib::delete(dir, "Parent").unwrap();
        assert!(lib::read_card(dir, "Child").unwrap().variant_of.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn archive_staging_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let stage = crate::voices::checked_zip::private_stage(None).unwrap();
        assert_eq!(stage.path().metadata().unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn lookup_distinguishes_busy_from_missing_and_uppercase_audio_is_accounted_for() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(crate::voices::lookup_audio(dir, "A").unwrap().is_none());
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        let guard = lib::lock(dir, "A").unwrap();
        assert_eq!(crate::voices::lookup_audio(dir, "A").unwrap_err(), lib::CHANGED);
        assert_eq!(crate::voices::checked_voice_reads(|| Ok(crate::voices::audio_path(dir, "A"))).unwrap_err(), lib::CHANGED);
        drop(guard);
        assert!(crate::voices::lookup_audio(dir, "A").unwrap().is_some());
        std::fs::write(dir.join("Reader.WAV"), b"audio").unwrap();
        let (voices, broken) = lib::list(dir);
        assert!(voices.iter().any(|v| v.name == "Reader") || broken.iter().any(|(n, _)| n == "Reader"));
    }

    #[test]
    fn marker_failures_abort_before_publication_and_release_unused_names() {
        for fail_at in [1, 2, 3, 4] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let imports = ["A", "B"].into_iter().map(|name| {
                lib::prepare_import(dir, name, std::iter::once(Ok(("wav", &b"audio"[..], 5)))).unwrap()
            }).collect();
            let mut step = 0;
            let result: Result<(), String> = lib::commit_with_markers(dir, imports, |_| panic!("published"), |file, pending| {
                step += 1;
                file.set_len(u64::from(pending))?;
                if step == fail_at {
                    return Err(std::io::Error::other("marker sync failed"));
                }
                Ok(())
            });
            assert!(result.unwrap_err().contains("marker sync failed"));
            for name in ["A", "B"] {
                assert!(lib::audio_path(dir, name).is_none());
                assert!(lib::published(dir, name).is_ok());
                assert_eq!(lib::free_name(dir, name), name);
            }
        }
    }

    #[test]
    fn an_unmarked_read_cannot_return_a_rolled_back_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("A.wav"), b"original").unwrap();
        drop(lib::namespace_access(dir).unwrap());
        drop(lib::project_publication(dir).unwrap());
        let result = lib::read_published(dir, "A", || {
            lib::delete(dir, "A")?;
            let files = [Ok(("wav", &b"audio"[..], 5)), Ok(("txt", &b"private"[..], 7))];
            let import = lib::prepare_import(dir, "A", files.into_iter())?;
            let mut observed = None;
            let failed: Result<(), String> = lib::commit_imports(dir, vec![import], |_| {
                observed = lib::read_transcript(dir, "A");
                Err("save failed".into())
            });
            assert_eq!(failed.unwrap_err(), "save failed");
            assert_eq!(observed.as_deref(), Some("private"));
            Ok(observed)
        });
        assert_eq!(result.unwrap_err(), lib::CHANGED);
        assert!(lib::list(dir).0.is_empty());
    }

    #[test]
    fn audio_lookup_pins_the_name_until_the_consumer_finishes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Local.wav"), b"original").unwrap();
        let audio = crate::voices::audio_path(dir, "Local").unwrap();
        assert_eq!(lib::delete(dir, "Local").unwrap_err(), lib::CHANGED);
        assert_eq!(std::fs::read(&audio).unwrap(), b"original");
        drop(audio);
        lib::delete(dir, "Local").unwrap();
        std::fs::write(dir.join(".work/Local.pending"), [1]).unwrap();
        assert_eq!(lib::free_name(dir, "Local"), "Local 2");
    }

    #[test]
    fn failed_undo_quarantines_only_the_unrecovered_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Local.wav"), b"local").unwrap();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for file in ["A.wav", "B.wav", "A.jpg"] {
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"audio").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let result: Result<(), String> = import_zip_with(dir, std::io::Cursor::new(&bytes), |_, _| {
            // A changed installed file prevents destructive undo on every platform.
            std::fs::write(dir.join("A.wav"), b"changed").unwrap();
            Err("save failed".into())
        });
        let error = result.unwrap_err();
        assert!(error.contains("save failed; rollback A:"), "{error}");
        assert!(!dir.join("B.wav").exists());
        assert_eq!(std::fs::read(dir.join("A.wav")).unwrap(), b"changed");
        assert_eq!(lib::published(dir, "A").unwrap_err(), lib::CHANGED);
        assert!(crate::voices::audio_path(dir, "A").is_none());
        assert_eq!(lib::default_voice(dir, "auto", false).as_deref(), Some("Local"));
        assert_eq!(export_zip(dir, &["A".into()]).unwrap_err(), lib::CHANGED);
        assert_eq!(crate::voices::prepare_reference(dir, "A", 10.0, 1).unwrap_err(), lib::CHANGED);
        assert!(!dir.join(".work/refs").exists());
        assert_eq!(lib::rename(dir, "A", "Other").unwrap_err(), lib::CHANGED);
        assert_eq!(lib::set_photo(dir, "A", b"new", "jpg").unwrap_err(), lib::CHANGED);
        assert_eq!(std::fs::read(dir.join("A.jpg")).unwrap(), b"audio");
        let revision = lib::voice_revision(dir, "Local").unwrap();
        let patch = json!({"variant_of":"A","variant":"soft"});
        assert_eq!(lib::patch_card(dir, "Local", &revision, &patch).unwrap_err(), lib::CHANGED);
        assert_eq!(lib::voice_revision(dir, "Local").unwrap(), revision);
        // Explicit recovery removes both the orphaned files and quarantine.
        for path in ["A.wav", "A.jpg", ".work/A.pending"] {
            std::fs::remove_file(dir.join(path)).unwrap();
        }
        assert_eq!(import_zip(dir, &bytes).unwrap().0, ["A", "B"]);
        assert_eq!(lib::list(dir).0.len(), 3);
    }

    #[tokio::test]
    async fn photo_open_pins_a_committed_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("A.wav"), b"audio").unwrap();
        std::fs::write(dir.join("A.jpg"), b"photo").unwrap();
        let request = || Request::builder().uri("/voices/photo?name=A").body(Body::empty()).unwrap();
        let writer = lib::lock(dir, "A").unwrap();
        assert_eq!(photo_response(dir, "A", request()).await.status(), StatusCode::CONFLICT);
        assert_eq!(crate::voices::prepare_reference(dir, "A", 10.0, 1).unwrap_err(), lib::CHANGED);
        drop(writer);
        let response = photo_response(dir, "A", request()).await;
        assert_eq!(response.status(), StatusCode::OK);
        lib::delete(dir, "A").unwrap();
        std::fs::write(dir.join("A.jpg"), b"replacement").unwrap();
        assert_eq!(&to_bytes(response.into_body(), 32).await.unwrap()[..], b"photo");
    }

    #[test]
    fn rollback_waits_for_a_reader_then_rechecks_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::thread::scope(|scope| {
            let (send, reader) = std::sync::mpsc::channel();
            let (done, result) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let files = [Ok(("wav", &b"audio"[..], 5))];
                let prepared = lib::prepare_import(dir, "A", files.into_iter()).unwrap();
                let outcome: Result<(), String> = lib::commit_imports(dir, vec![prepared], |revisions| {
                    send.send(lib::lock(dir, "A")?).unwrap();
                    with_voice_revisions(dir, revisions, || panic!("reader holds A"))
                });
                done.send(outcome).unwrap();
            });
            let guard = reader.recv().unwrap();
            assert!(lib::installed_revision(dir, "A").is_ok());
            assert_eq!(lib::voice_revision(dir, "A").unwrap_err(), lib::CHANGED);
            assert_eq!(result.recv_timeout(std::time::Duration::from_millis(100)), Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            drop(guard);
            assert_eq!(result.recv().unwrap().unwrap_err(), lib::CHANGED);
        });
        assert!(!dir.join("A.wav").exists());
    }

    #[test]
    fn lower_case_aliases_reserve_originals_sidecars_and_numbered_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("ẞ.wav"), b"local").unwrap();
        std::fs::create_dir(dir.join(".originals")).unwrap();
        std::fs::write(dir.join(".originals/ẞ 2.WAV"), b"original").unwrap();
        std::fs::write(dir.join("ẞ 3.words.json"), b"[]").unwrap();
        assert_eq!(lib::free_name(dir, "ß"), "ß 4");
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in ["ß.wav", "ẞ 4.wav"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"incoming").unwrap();
        }
        let (added, _) = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap();
        assert_eq!(added, [("ß".into(), "ß 5".into()), ("ẞ 4".into(), "ẞ 4".into())]);
        assert_eq!(std::fs::read(dir.join("ẞ.wav")).unwrap(), b"local");
    }

    #[test]
    fn capital_sharp_s_is_occupied_for_import_and_free_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("ẞ.wav"), b"local").unwrap();
        assert_eq!(lib::free_name(dir, "ẞ"), "ẞ 2");
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        zip.start_file("ẞ.wav", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"incoming").unwrap();
        let (added, _) = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap();
        assert_eq!(added[0].1, "ẞ 2");
        assert_eq!(std::fs::read(dir.join("ẞ.wav")).unwrap(), b"local");
    }

    #[test]
    fn valid_large_voice_metadata_round_trips_and_matches_across_utf8_boundaries() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let text = format!("{}я{}", "a".repeat(16383), "b".repeat(1 << 20));
        std::fs::write(src.path().join("A.wav"), b"audio").unwrap();
        std::fs::write(src.path().join("A.txt"), &text).unwrap();
        std::fs::write(src.path().join("A.json"), format!(r#"{{"source":"{}"}}"#, "a".repeat(1 << 20))).unwrap();
        std::fs::write(src.path().join("A.words.json"), format!("[{}]", " ".repeat(8 << 20))).unwrap();
        let zip = export_zip(src.path(), &["A".into()]).unwrap();
        assert_eq!(import_zip(dst.path(), &zip).unwrap().0, ["A"]);
        assert_eq!(std::fs::read_to_string(dst.path().join("A.txt")).unwrap(), text);
        assert_eq!(import_zip(dst.path(), &zip).unwrap().1, ["A"]);
    }

    #[test]
    fn mixed_case_expansion_collides_in_the_archive_and_the_library() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Straẞe.wav"), b"local").unwrap();
        assert_eq!(lib::free_name(dir, "STRASSE"), "STRASSE 2");
        for duplicate in [true, false] {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for name in ["STRASSE.wav", if duplicate { "Straẞe.wav" } else { "Straẞe 2.wav" }] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(b"incoming").unwrap();
            }
            let result = import_zip_mapped_reader(dir, zip.finish().unwrap());
            if duplicate {
                assert!(result.is_err());
                assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
            } else {
                assert_eq!(result.unwrap().0[0].1, "STRASSE 3");
            }
        }
    }

    #[test]
    fn allocation_reserves_portable_aliases_before_numbering() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Straße.wav"), b"local").unwrap();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in ["Straße.wav", "STRASSE 2.wav"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"incoming").unwrap();
        }
        let (added, _) = import_zip_mapped_reader(dir, zip.finish().unwrap()).unwrap();
        assert_eq!(added[0].1, "STRASSE 2");
        assert_eq!(added[1].1, "Straße 3");
    }

    #[test]
    fn compact_card_remains_transferable_at_the_metadata_boundary() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let card = format!(r#"{{"source":"{}"}}"#, "a".repeat((16 << 20) - 16));
        std::fs::write(src.path().join("A.wav"), b"audio").unwrap();
        std::fs::write(src.path().join("A.json"), &card).unwrap();
        let zip = export_zip(src.path(), &["A".into()]).unwrap();
        assert_eq!(import_zip(dst.path(), &zip).unwrap().0, ["A"]);
        assert_eq!(std::fs::read_to_string(dst.path().join("A.json")).unwrap(), card);
        let exported = export_zip(dst.path(), &["A".into()]).unwrap();
        assert_eq!(import_zip(src.path(), &exported).unwrap().1, ["A"]);
    }

    #[test]
    fn nonblank_sidecars_are_bounded_before_library_or_replay_reads() {
        let dir = tempfile::tempdir().unwrap();
        for case in ["txt", "json", "word", "oversized_timings", "count"] {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("A.wav", opts).unwrap();
            zip.write_all(b"audio").unwrap();
            let ext = if matches!(case, "word" | "count" | "oversized_timings") { "words.json" } else { case };
            zip.start_file(format!("A.{ext}"), opts).unwrap();
            match case {
                "count" | "oversized_timings" => {
                    let word = r#"{"word":"a","start":0,"end":1}"#;
                    let chunk = format!("{word},").repeat(1024);
                    zip.write_all(b"[").unwrap();
                    let chunks = if case == "count" { 256 } else { 1200 };
                    for _ in 0..chunks {
                        zip.write_all(chunk.as_bytes()).unwrap();
                    }
                    write!(zip, "{word}]").unwrap();
                }
                "word" => write!(zip, r#"[{{"word":"{}","start":0,"end":1}}]"#, "a".repeat(262145)).unwrap(),
                _ => {
                    if case == "json" {
                        zip.write_all(b"{\"source\":\"").unwrap();
                    }
                    for _ in 0..1025 {
                        zip.write_all(&[b'a'; 16384]).unwrap();
                    }
                    if case == "json" {
                        zip.write_all(b"\"}").unwrap();
                    }
                }
            }
            if case == "count" {
                let (added, _) = import_zip_mapped_reader(dir.path(), zip.finish().unwrap()).unwrap();
                assert_eq!(added, [("A".into(), "A".into())]);
                let dest = tempfile::tempdir().unwrap();
                let exported = export_zip(dir.path(), &["A".into()]).unwrap();
                assert_eq!(import_zip(dest.path(), &exported).unwrap().0, ["A"]);
                assert_eq!(lib::read_words(dest.path(), "A").unwrap().len(), 262145);
                continue;
            }
            let error = import_zip_mapped_reader(dir.path(), zip.finish().unwrap()).unwrap_err();
            assert!(error.contains("voice metadata too large"), "{error}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn compressed_oversized_metadata_is_refused_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        for ext in ["json", "txt", "words.json"] {
            let mut out = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            out.start_file("A.wav", opts).unwrap();
            out.write_all(b"audio").unwrap();
            out.start_file(format!("A.{ext}"), opts).unwrap();
            for _ in 0..513 {
                out.write_all(&[b' '; 16384]).unwrap();
            }
            let err = import_zip_mapped_reader(dir.path(), out.finish().unwrap()).unwrap_err();
            assert!(err.contains("voice metadata too large"), "{err}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn disk_archive_checks_last_card_and_duplicate_names_before_import() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("A.wav");
        std::fs::write(&local, "local").unwrap();
        for case in ["duplicate", "card", "valid"] {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            for name in ["A.wav", "Z.wav"] {
                zip.start_file(name, opts).unwrap();
                for _ in 0..128 {
                    zip.write_all(&[1; 16384]).unwrap();
                }
            }
            zip.start_file("Z.json", opts).unwrap();
            zip.write_all(if case == "card" { b"{" } else { b"{}" }).unwrap();
            let mut file = zip.finish().unwrap();
            if case == "duplicate" {
                file.rewind().unwrap();
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).unwrap();
                for _ in 0..2 {
                    let at = bytes.windows(5).position(|w| w == b"Z.wav").unwrap();
                    bytes[at] = b'A';
                }
                file.rewind().unwrap();
                file.write_all(&bytes).unwrap();
            }
            let result = import_zip_mapped_reader(dir.path(), file);
            if case == "valid" {
                assert_eq!(result.unwrap().0, [("A".into(), "A 2".into()), ("Z".into(), "Z".into())]);
            } else {
                assert!(result.is_err());
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            }
            assert_eq!(std::fs::read(&local).unwrap(), b"local");
        }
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
    match joined(tokio::task::spawn_blocking(move || {
        let _namespace = lib::namespace_access(&p.voices_dir)?;
        ref_selection::select(&p, &name, source)
    }).await) {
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
