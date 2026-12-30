//! Маршруты библиотеки голосов: список с карточками, фото, транскрипт рефа, импорт файлов и архивов, экспорт,
//! очистка голоса и распознавание транскрипта задачами очереди.

use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};

use axum::extract::{Multipart, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::voices::{jobs as voice_jobs, library as lib, read_lock, ref_selection, transfer as voice_transfer};
use crate::voices::jobs::VoicePaths;
use crate::app::recognition;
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

fn require_audio(dir: &Path, name: &str) -> Result<(), Response> {
    lib::published(dir, name).map_err(bad)?;
    lib::audio_path(dir, name).map(|_| ()).ok_or_else(|| missing(name))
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
            let snapshot = lib::listed_version(dir, &voice.name);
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
    expected_revision: Option<String>,
}

struct Sample {
    path: PathBuf,
    _lock: std::fs::File,
    _input: super::RenderInput,
    _work: tempfile::TempDir,
}

pub(crate) async fn sample_response(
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
            crate::app::serve_file_range(&sample.path, req, None).await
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
    let work = dir.join(lib::WORK);
    reject_link(&work)?;
    reject_link(&work.join(format!("{name}.lock")))?;
    reject_link(&work.join(format!("{name}.pending")))?;
    lib::published(dir, name).map_err(bad)?;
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
    let guard = lib::read_lock(dir, name).map_err(bad)?;
    let _visible = lib::published(dir, name).map_err(bad)?;
    let path = locate()?.ok_or_else(|| bad(lib::CHANGED))?;
    reject_link(&path)?;
    let resolved = path.canonicalize().map_err(|e| bad(e.to_string()))?;
    if resolved.parent() != path.parent() || resolved.file_stem() != path.file_stem() {
        return Err(bad(t!("voices-bad-name")));
    }
    Ok((guard, path))
}

fn sample_input(dir: &Path, name: &str, path: &Path) -> Result<super::RenderInput, Response> {
    let pin = super::snapshot::Pin::open(path).map_err(bad)?.ok_or_else(|| bad(lib::CHANGED))?;
    let input = pin.guard().map_err(bad)?;
    reject_link(&dir.join(".originals"))?;
    super::namespace::ownership(dir, name).map_err(bad)?;
    let folder = path.parent().ok_or_else(|| bad(lib::CHANGED))?;
    for ext in lib::AUDIO_EXTS {
        let other = folder.join(format!("{name}.{ext}"));
        if other != path && other.try_exists().map_err(|e| bad(e.to_string()))? {
            return Err(bad(lib::CHANGED));
        }
    }
    Ok(input)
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
    let required = match query.expected_revision.as_deref() {
        None => None,
        Some(s) if s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) => Some(s.to_ascii_lowercase()),
        _ => return Err(bad("invalid audio revision")),
    };
    let dir = match dir.canonicalize() {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing(&name)),
        Err(e) => return Err(bad(e.to_string())),
    };
    let (guard, path) = sample_source(&dir, &name, original).map_err(|response| {
        if required.is_some() && response.status() == StatusCode::NOT_FOUND {
            refuse(StatusCode::CONFLICT, lib::CHANGED, lib::CHANGED)
        } else {
            response
        }
    })?;
    let source = sample_input(&dir, &name, &path)?;
    let profile = query.profile.as_deref() == Some("1");

    // Открытый дескриптор переживает rename, но не перезапись на месте.
    // Фиксируем только выбранную запись, без карточки, текста и таймингов.
    let work = tempfile::tempdir().map_err(|e| bad(e.to_string()))?;
    let ext = path.extension().ok_or_else(|| bad(lib::CHANGED))?;
    let audio = work.path().join("source").with_extension(ext);
    let mut output = std::fs::File::create_new(&audio).map_err(|e| bad(e.to_string()))?;
    let size = std::io::copy(&mut source.file(), &mut output).map_err(|e| bad(e.to_string()))?;
    drop(output);
    let frozen = super::RenderInput::open(&audio).map_err(bad)?;
    source.verify(&path).map_err(bad)?;
    let revision = (profile || expected.is_some() || required.is_some())
        .then(|| lib::audio_revision(&audio)).transpose().map_err(bad)?;
    frozen.verify(&audio).map_err(bad)?;
    if expected.is_some() && expected != revision {
        return Err(bad(lib::CHANGED));
    }
    if required.is_some() && required != revision {
        return Err(refuse(StatusCode::CONFLICT, lib::CHANGED, lib::CHANGED));
    }
    if !profile {
        return Ok(Sample { path: audio, _lock: guard, _input: frozen, _work: work });
    }
    if size == 0 {
        return Err(bad(t!("voice-ref-invalid")));
    }
    drop(source);
    drop(guard);
    let window = work.path().join("window.wav");
    slice(&audio, &window, 0.0, SECONDS as f64, RATE).map_err(bad)?;
    frozen.verify(&audio).map_err(bad)?;
    let (samples, rate) = wavio::read_mono_f32_head(&window, RATE as usize * SECONDS).map_err(bad)?;
    if rate != RATE || samples.is_empty() || samples.iter().any(|sample| !sample.is_finite()) {
        return Err(bad(t!("voice-ref-invalid")));
    }
    std::fs::write(&window, wavio::encode_wav(&samples, RATE as i32, 1)).map_err(|e| bad(e.to_string()))?;
    let window_input = super::RenderInput::open(&window).map_err(bad)?;
    let (guard, live) = sample_source(&dir, &name, original).map_err(|response| {
        if response.status() == StatusCode::NOT_FOUND { bad(lib::CHANGED) } else { response }
    })?;
    let current = sample_input(&dir, &name, &live)?;
    if Some(lib::audio_revision(&live).map_err(bad)?) != revision {
        return Err(bad(lib::CHANGED));
    }
    current.verify(&live).map_err(bad)?;
    Ok(Sample { path: window, _lock: guard, _input: window_input, _work: work })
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferenceRequest {
    name: String,
    source: String,
    span: std::ops::Range<usize>,
    lang: String,
    draft: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferenceQuery {
    reference_id: String,
}

mod reveal;
pub(crate) mod approvals;

struct Reference {
    approved: bool,
    reviews: voice_transfer::snapshot::Reviews,
    expiry: tokio::task::JoinHandle<()>,
    deadline: std::time::Instant,
    generation: String,
    lang: String,
}

#[derive(Clone)]
pub(crate) struct References(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Reference>>>);

pub(super) static REFERENCES: std::sync::LazyLock<References> =
    std::sync::LazyLock::new(|| References(Default::default()));

impl Default for References {
    fn default() -> Self {
        REFERENCES.clone()
    }
}

fn reference_error(error: String) -> Response {
    if error == t!("voice-transfer-gone") {
        return refuse(StatusCode::GONE, "transfer_gone", error);
    }
    if error == lib::CHANGED || error == t!("voice-ref-invalid") {
        return bad(error);
    }
    tracing::warn!("transfer reference: {error}");
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "transfer_reference_failed", t!("voice-ref-invalid"))
}

impl References {
    pub(super) fn prepare(&self, p: &VoicePaths, owner: &str, request: ReferenceRequest) -> Result<Value, String> {
        let ReferenceRequest { name, source, span, lang, draft } = request;
        if lang.trim().is_empty() || lang.contains('\0') || lib::check_name(&name).as_deref() != Ok(name.as_str())
            || !matches!(source.as_str(), "current" | "original")
        {
            return Err(t!("voice-ref-invalid"));
        }
        let deadline = std::time::Instant::now() + if owner.starts_with("transfer:") {
            approvals::TTL
        } else {
            voice_transfer::PREVIEW_LIFETIME
        };
        let mut reviews = voice_transfer::snapshot::Reviews::default();
        let id = reviews.register(p, owner, &name, &source, span)?;
        if draft.is_some() {
            reviews.edit(p, owner, &id, draft)?;
        }
        let mut result = reviews.with_review(p, owner, &id, |review| {
            let config = crate::engines::models::try_load_selection(&p.models_root).map_err(|e| e.to_string())?;
            let seconds = match config.get("higgs_ref_secs") {
                None => 12.0,
                Some(value) => value.as_str().and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0).ok_or_else(|| t!("voice-ref-invalid"))?,
            };
            let max_samples = (seconds * f64::from(review.rate)).floor() as usize;
            if review.samples.len() > max_samples {
                return Err(t!("voice-ref-invalid"));
            }
            let mut modes = Vec::new();
            for engine in review.modes(p, &lang)? {
                for (mode, enabled) in [("timbre", engine.timbre), ("ref_text", engine.ref_text)] {
                    if enabled {
                        modes.push(json!({"engine":engine.engine, "mode":mode, "max_samples":engine.max_samples}));
                    }
                }
            }
            Ok(json!({
                "reference_id":id, "url":format!("/voices/transfer/reference?reference_id={id}"),
                "name":review.voice.name, "source":review.voice.source, "span":review.span, "rate":review.rate,
                "draft":review.draft.or(review.inherited), "lang":lang, "modes":modes, "max_samples":max_samples
            }))
        })?;
        reviews.with_review(p, owner, &id, |_| Ok(()))?;
        let mut entries = self.0.lock().map_err(|_| "reference cache poisoned")?;
        let now = std::time::Instant::now();
        entries.retain(|_, entry| entry.deadline > now && !entry.expiry.is_finished());
        if entries.len() >= 128 {
            return Err("reference cache full".into());
        }
        result["expires_in_s"] = json!(deadline.checked_duration_since(now).ok_or_else(|| t!("voice-transfer-gone"))?.as_secs());
        let generation = uuid::Uuid::new_v4().to_string();
        result["generation"] = json!(generation);
        let cache = std::sync::Arc::downgrade(&self.0);
        let expiring = id.clone();
        let expiry = tokio::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            if let Some(cache) = cache.upgrade() {
                match cache.lock() {
                    Ok(mut entries) => { entries.remove(&expiring); }
                    Err(error) => tracing::error!("reference expiry: {error}"),
                }
            }
        });
        entries.insert(id, Reference {
            approved: !owner.starts_with("transfer:"), reviews, deadline, generation, lang, expiry,
        });
        Ok(result)
    }

    fn access<T>(&self, id: &str, action: impl FnOnce(&mut Reference) -> Result<T, String>) -> Result<T, String> {
        let mut entries = self.0.lock().map_err(|_| "reference cache poisoned")?;
        entries.retain(|_, entry| entry.deadline > std::time::Instant::now() && !entry.expiry.is_finished());
        let entry = entries.get_mut(id).ok_or_else(|| t!("voice-transfer-gone"))?;
        let result = action(entry);
        if matches!(&result, Err(error) if error == lib::CHANGED) {
            entries.remove(id);
        }
        result
    }

    pub(super) fn reviewed<T>(&self, p: &VoicePaths, owner: &str, id: &str,
        action: impl FnOnce(voice_transfer::snapshot::Review<'_>, &str) -> Result<T, String>,
    ) -> Result<T, String> {
        self.access(id, |entry| entry.reviews.with_review(p, owner, id, |review| action(review, &entry.generation)))
    }

    fn read<T>(&self, p: &VoicePaths, owner: &str, id: &str, read: impl FnOnce(&[f32], u32) -> Result<T, String>) -> Result<T, String> {
        self.access(id, |entry| {
            let value = entry.reviews.with_review(p, owner, id, |review| read(review.samples, review.rate))?;
            entry.reviews.with_review(p, owner, id, |_| Ok(value))
        })
    }
}

pub(crate) async fn transfer_reference(
    State(st): State<AppState>, axum::Extension(cache): axum::Extension<References>,
    Json(request): Json<ReferenceRequest>,
) -> Response {
    let owner = crate::app::current_actor();
    if !owner.starts_with("window:") {
        return refuse(StatusCode::FORBIDDEN, "transfer_window_only", "window");
    }
    match joined(tokio::task::spawn_blocking(move || cache.prepare(&paths(&st), &owner, request)).await) {
        Ok(Ok(info)) => ([(header::CACHE_CONTROL, "no-store")], Json(info)).into_response(),
        Ok(Err(error)) => reference_error(error),
        Err(response) => response,
    }
}

pub(crate) async fn reference_audio(
    State(st): State<AppState>, axum::Extension(cache): axum::Extension<References>,
    Query(query): Query<ReferenceQuery>, req: axum::extract::Request,
) -> Response {
    let owner = crate::app::current_actor();
    if !owner.starts_with("window:") {
        return refuse(StatusCode::FORBIDDEN, "transfer_window_only", "window");
    }
    match joined(tokio::task::spawn_blocking(move || {
        cache.read(&paths(&st), &owner, &query.reference_id, |samples, rate| {
            let wav = tempfile::Builder::new().suffix(".wav").tempfile().map_err(|e| e.to_string())?;
            crate::audio::wavio::write_mono_f32(wav.path(), samples, rate)?;
            Ok(wav)
        })
    }).await) {
        Ok(Ok(wav)) => {
            let mut response = crate::app::serve_file_range(wav.path(), req, None).await;
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Ok(Err(error)) => reference_error(error),
        Err(response) => response,
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn verify29_reference_binds_cut_transcript_generation_and_window_over_http() {
        use voice_transfer::modes::{Choice, Mode};
        let (tmp, p) = ref_selection::tests::fixture();
        let mut samples = vec![0.25; 48000];
        samples[16000..32000].fill(-0.5);
        crate::audio::wavio::write_mono_f32(&p.voices_dir.join("A.wav"), &samples, 16000).unwrap();
        let mut state = AppState::new(tmp.path());
        state.voices_dir = p.voices_dir.clone();
        state.models_root = p.models_root.clone();
        let router = crate::build_router(state);
        let send = |path: &str, window: &str, body: Value| {
            router.clone().oneshot(Request::post(path)
                .header("host", "localhost").header("origin", "http://localhost")
                .header("x-speech-window", window).header("content-type", "application/json")
                .body(Body::from(body.to_string())).unwrap())
        };
        let path = "/voices/transfer";
        let mut inputs = Vec::new();
        for (start, draft) in [(0, "First"), (16000, "Second")] {
            let response = send("/voices/transfer/reference", "main", json!({
                "name":"A","source":"current","lang":"en","draft":draft,
                "span":{"start":start,"end":start+16000}
            })).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
            let info: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(info["generation"].is_string());
            assert_eq!(info["draft"], draft);
            REFERENCES.reviewed(&p, "window:main", info["reference_id"].as_str().unwrap(), |review, generation| {
                assert_eq!(info["generation"], generation);
                let choice = Choice {
                    engine: crate::engines::qwen_tts::ENGINE, mode: Mode::RefText, lang: "en", automatic_stress: false,
                };
                let (_, transcript) = voice_transfer::modes::reference(&review, choice, 2.0)?;
                let wav = tmp.path().join("request.wav");
                let params = crate::engines::tts_host::Params::default();
                let request = voice_transfer::render::request(&wav, review.samples, review.rate, transcript, "Target", choice.lang, &params)?;
                assert_eq!(request.ref_text, Some(draft));
                assert_eq!(request.lang, "en");
                let (pcm, rate) = crate::audio::wavio::read_mono_f32(request.ref_wav.unwrap())?;
                assert_eq!(rate, 16000);
                assert_eq!(pcm, samples[start..start+16000]);
                Ok(())
            }).unwrap();
            let input = json!({"source":"A","lang":"en","text":"Target","engine":crate::engines::qwen_tts::ENGINE,
                "mode":"ref_text","reference_id":info["reference_id"],"generation":info["generation"]});
            assert_eq!(send(path, "other", input.clone()).await.unwrap().status(), StatusCode::GONE);
            for (key, value) in [("lang","ru"), ("engine","unknown"), ("mode","unknown")] {
                let mut invalid = input.clone();
                invalid[key] = json!(value);
                assert_eq!(send(path, "main", invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
            }
            assert_eq!(send(path, "main", input.clone()).await.unwrap().status(), StatusCode::CONFLICT);
            inputs.push(input);
        }
        let mut mixed = inputs[0].clone();
        mixed["generation"] = inputs[1]["generation"].clone();
        assert_eq!(send(path, "main", mixed).await.unwrap().status(), StatusCode::GONE);
        std::fs::write(p.voices_dir.join("A.txt"), "changed").unwrap();
        assert_eq!(send(path, "main", inputs[0].clone()).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(send(path, "main", inputs[0].clone()).await.unwrap().status(), StatusCode::GONE);
    }

    #[tokio::test]
    async fn reference_is_window_private_and_ranges_only_the_cut() {
        let (tmp, p) = ref_selection::tests::fixture();
        let mut state = AppState::new(tmp.path());
        state.voices_dir = p.voices_dir;
        state.models_root = p.models_root;
        let router = crate::build_router(state);
        let post = "/voices/transfer/reference";
        let send = |path: &str, window: &str, agent: bool, body: Option<Value>| {
            let mut request = if body.is_some() { Request::post(path) } else { Request::get(path) }
                .header("host", "localhost").header("origin", "http://localhost")
                .header("content-type", "application/json").header("range", "bytes=0-3");
            if !window.is_empty() { request = request.header("x-speech-window", window); }
            if agent { request = request.header("x-speech-agent", "1"); }
            router.clone().oneshot(request.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string()))).unwrap())
        };
        let input = |end| Some(json!({"name":"A","source":"current","lang":"ru","span":{"start":4001,"end":end}}));
        assert_eq!(send(post, "main", true, input(36000)).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(send(post, "main", false, input(36002)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let response = send(post, "main", false, input(36000)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        let info: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(info["rate"], 16000);
        assert_eq!(info["max_samples"], 32000);
        assert!(info["draft"].is_null() && info["modes"].is_array());
        let url = info["url"].as_str().unwrap();
        assert_eq!(send(url, "main", true, None).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(send(url, "other", false, None).await.unwrap().status(), StatusCode::GONE);
        let audio = send(url, "main", false, None).await.unwrap();
        assert_eq!(audio.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(audio.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(&axum::body::to_bytes(audio.into_body(), 4).await.unwrap()[..], b"RIFF");
        let old = Some(json!({"source":"A","lang":"en","text":"Hello"}));
        assert_eq!(send("/voices/transfer", "", false, old).await.unwrap().status(), StatusCode::CONFLICT);
        std::fs::remove_file(tmp.path().join("A.wav")).unwrap();
        assert_eq!(send(url, "main", false, None).await.unwrap().status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn expiry_and_edits_during_read_discard_only_the_affected_reference() {
        let (_tmp, p) = ref_selection::tests::fixture();
        let cache = References(Default::default());
        let register = || cache.prepare(&p, "main", ReferenceRequest {
            name:"A".into(), source:"current".into(), span:4000..36000, lang:"ru".into(), draft:None,
        }).unwrap()["reference_id"].as_str().unwrap().to_owned();
        let expired = register();
        let current = register();
        cache.0.lock().unwrap().get_mut(&expired).unwrap().deadline = std::time::Instant::now();
        assert!(cache.read(&p, "main", &expired, |_,_| Ok(())).is_err());
        assert_eq!(cache.read(&p, "main", &current, |samples,_| Ok(samples.len())).unwrap(), 32000);
        assert_eq!(cache.read(&p, "main", &current, |_,_| {
            std::fs::write(p.voices_dir.join("A.txt"), "edited").unwrap();
            Ok(())
        }).unwrap_err(), lib::CHANGED);
        assert!(cache.0.lock().unwrap().is_empty());
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TrialRequest {
    source: String,
    lang: String,
    text: String,
    reference_id: String,
    generation: String,
    engine: String,
    mode: String,
    #[serde(default)]
    automatic_stress: bool,
    seed: Option<u64>,
}

fn prepare_trial(p: &VoicePaths, owner: &str, input: &TrialRequest) -> Result<voice_transfer::modes::Trial, String> {
    use voice_transfer::modes::{Choice, Mode};
    let id = &input.reference_id;
    REFERENCES.access(id, |entry| {
        if !entry.approved || entry.generation != input.generation {
            return Err(t!("voice-transfer-gone"));
        }
        entry.reviews.with_review(p, owner, id, |review| {
            if input.lang != entry.lang || review.voice.name != input.source {
                return Err(t!("voice-ref-invalid"));
            }
            Ok(())
        })?;
        let mode = match input.mode.as_str() {
            "timbre" => Mode::Timbre,
            "ref_text" => Mode::RefText,
            _ => return Err(t!("voice-ref-invalid")),
        };
        let choice = Choice { engine: &input.engine, mode, lang: &input.lang, automatic_stress: input.automatic_stress };
        let mut params = crate::engines::recommended_sampling(&input.engine, &Default::default());
        if let Some(seed) = input.seed {
            params.seed_mode = "fixed".into();
            params.seed = seed;
        }
        entry.reviews.trial(p, owner, id, choice, input.text.trim(), params)
    })
}

pub async fn transfer(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    if body["mode"] == "conversion" {
        let owner = crate::app::current_actor();
        if !owner.starts_with("window:") && !owner.starts_with("transfer:") {
            return refuse(StatusCode::FORBIDDEN, "transfer_window_only", "window");
        }
        let state = st.clone();
        let prepared = tokio::task::spawn_blocking(move || voice_transfer::conversion::prepare(state, body)).await;
        let binding = match joined(prepared) {
            Ok(Ok(binding)) => binding,
            Ok(Err(code)) if matches!(code.as_str(), "missing_contract" | "unavailable") => {
                return (StatusCode::CONFLICT, Json(json!({
                    "error":code, "reason_code":code, "method":null, "detail":code
                }))).into_response();
            }
            Ok(Err(e)) => return bad(e),
            Err(response) => return response,
        };
        let job: jobs::JobFn = Box::new(move |progress| binding.generate(&|event| progress(event)));
        let meta = jobs::JobMeta::new(jobs::JobKind::VoiceTransfer, Some("voice:transfer"));
        return match st.jobs.enqueue(meta, job).await {
            Ok(job_id) => Json(json!({"job_id":job_id})).into_response(),
            Err(e) => crate::app::enqueue_error(e),
        };
    }
    if ["method", "source_revision", "target", "target_revision", "span"].iter().any(|key| body.get(*key).is_some()) {
        return bad(t!("voice-ref-invalid"));
    }
    let source = match exact_name(&body, "source") { Ok(n) => n, Err(e) => return bad(e) };
    let lang = body["lang"].as_str().unwrap_or("").trim().to_string();
    let text = body["text"].as_str().unwrap_or("").trim().to_string();
    if let Err(e) = voice_transfer::validate_text(&lang, &text) {
        return bad(e);
    }
    if ["reference_id", "generation", "engine", "mode", "automatic_stress", "seed"].iter().any(|key| body.get(*key).is_some()) {
        let owner = crate::app::current_actor();
        if !owner.starts_with("window:") && !owner.starts_with("transfer:") {
            return refuse(StatusCode::FORBIDDEN, "transfer_window_only", "window");
        }
        let Ok(input) = serde_json::from_value::<TrialRequest>(body) else { return bad(t!("voice-ref-invalid")) };
        let p = paths(&st);
        let prepared = tokio::task::spawn_blocking(move || {
            let trial = prepare_trial(&p, &owner, &input)?;
            Ok::<_, String>((p, trial, input.generation, owner))
        }).await;
        let (p, trial, generation, owner) = match joined(prepared) {
            Ok(Ok(result)) => result,
            Ok(Err(e)) if e == t!("voice-transfer-gone") => return reference_error(e),
            Ok(Err(e)) if e == t!("voice-transfer-model") => return refuse(StatusCode::CONFLICT, "transfer_model_missing", e),
            Ok(Err(e)) => return bad(e),
            Err(response) => return response,
        };
        let job: jobs::JobFn = Box::new(move |progress| {
            voice_transfer::render::generate(&p, &trial, &owner, &generation, &|event| progress(event))
                .map(|mut result| {
                    // A job receipt is visible to studio_wait. The local recipe
                    // may include the voice's private inherited transcript.
                    if owner.starts_with("transfer:") {
                        if let Some(object) = result.as_object_mut() { object.remove("recipe"); }
                    }
                    result
                })
        });
        return match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::VoiceTransfer, Some("voice:transfer")), job).await {
            Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
            Err(e) => crate::app::enqueue_error(e),
        };
    }
    if let Err(response) = require_audio(&st.voices_dir, &source) {
        return response;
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
    let Some(id) = q.get("id").cloned() else { return bad(t!("voice-transfer-gone")) };
    let owner = crate::app::current_actor();
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || {
        let work = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = work.path().join("sample.wav");
        voice_transfer::compare::sample(&p, &owner, &id, &path)?;
        Ok::<_, String>((work, path, p, owner, id))
    }).await) {
        Ok(Ok((_work, path, p, owner, id))) => {
            let get = req.method() == axum::http::Method::GET;
            let mut response = crate::app::serve_file_range(&path, req, None).await;
            if get && response.status() == StatusCode::OK {
                if let Err(error) = voice_transfer::compare::sampled(&p, &owner, &id) {
                    return bad(error);
                }
            }
            response.headers_mut().insert(axum::http::header::CACHE_CONTROL, "no-store".parse().unwrap());
            response
        }
        Ok(Err(e)) if e == t!("voice-transfer-gone") => refuse(StatusCode::NOT_FOUND, "transfer_gone", e),
        Ok(Err(e)) => bad(e),
        Err(r) => r,
    }
}

/// POST /voices/transfer/keep {id, name} — прослушанный образец становится голосом библиотеки.
pub async fn transfer_keep(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    if body.get("reference_id").is_some() && body.get("name").and_then(Value::as_str)
        .is_some_and(|name| lib::check_name(name).is_err())
    {
        return bad(t!("voice-transfer-name"));
    }
    let id = body["id"].as_str().unwrap_or("").to_string();
    let name = match new_name(&body, "name") { Ok(n) => n, Err(e) => return bad(e) };
    if !name.chars().any(char::is_alphanumeric) {
        return bad(t!("voice-transfer-name"));
    }
    let p = paths(&st);
    let owner = crate::app::current_actor();
    match joined(tokio::task::spawn_blocking(move || {
        let variant = match (body.get("variant_of"), body.get("variant")) {
            (None, None) => None,
            (Some(Value::String(parent)), Some(Value::String(label))) => Some((parent.as_str(), label.as_str())),
            _ => return Err(t!("voice-ref-invalid")),
        };
        let binding = match (body.get("reference_id"), body.get("generation")) {
            (None, None) => None,
            (Some(Value::String(reference)), Some(Value::String(generation))) => Some((reference.as_str(), generation.as_str())),
            _ => return Err(t!("voice-ref-invalid")),
        };
        voice_transfer::compare::keep_selected(&p, &owner, &id, &name, variant, binding)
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
    if !name.is_empty() {
        if let Err(error) = lib::published(dir, name) {
            return bad(error);
        }
    }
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
    let transcript = match edit {
        Edit::Card => None,
        Edit::Transcript => {
            let Some(text) = body.get("text").and_then(Value::as_str) else { return bad("text must be a string") };
            if !text.is_empty() && text.trim().is_empty() {
                return bad("use an empty string to remove the transcript");
            }
            Some(text)
        }
    };
    let read = match read_lock(dir, &name) {
        Ok(read) => read,
        Err(e) => return bad(e),
    };
    if let Err(error) = lib::published(dir, &name) {
        return bad(error);
    }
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
    drop(read);
    let result = match transcript {
        Some(text) => lib::save_transcript(dir, &name, &current, text, None, false),
        None => lib::patch_card(dir, &name, &current, &body["card"]),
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
    enqueue_voice(p, queue, kind, name, then_transcribe, None).await
}

struct CardRequest {
    requested: Option<String>,
    recognize: voice_jobs::ReferenceAsr,
}

async fn queued_revision(dir: PathBuf, name: String) -> Result<String, Response> {
    joined(tokio::task::spawn_blocking(move || {
        let _read = read_lock(&dir, &name).map_err(bad)?;
        require_audio(&dir, &name)?;
        lib::voice_revision(&dir, &name).map_err(bad)
    }).await)?
}

async fn enqueue_voice(
    p: VoicePaths, queue: &jobs::JobQueue, kind: jobs::JobKind, name: String, then_transcribe: bool, card: Option<CardRequest>,
) -> Response {
    let expected = match queued_revision(p.voices_dir.clone(), name.clone()).await {
        Ok(rev) => rev,
        Err(r) => return r,
    };
    enqueue_expected(p, queue, kind, name, then_transcribe, expected, card).await
}

async fn enqueue_expected(
    p: VoicePaths, queue: &jobs::JobQueue, kind: jobs::JobKind, name: String, then_transcribe: bool, expected: String,
    card: Option<CardRequest>,
) -> Response {
    if kind == jobs::JobKind::VoiceClean && !voice_jobs::clean_ready(&p) {
        return refuse(StatusCode::CONFLICT, "clean_missing", t!("voice-clean-missing"));
    }
    let key = format!("voice:{name}");
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        run_job(kind, then_transcribe, &expected,
            |rev| voice_jobs::clean_expected(&p, &name, Some(rev), &cb),
            |rev| match card {
                Some(card) => voice_jobs::transcribe_card(&p, &name, rev, card.requested.as_deref(), &cb, card.recognize),
                None => voice_jobs::transcribe_expected(&p, &name, "", Some(rev), &cb),
            },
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

#[derive(Clone)]
pub(crate) struct ReferenceState {
    paths: VoicePaths,
    jobs: jobs::JobQueue,
}

impl axum::extract::FromRef<AppState> for ReferenceState {
    fn from_ref(st: &AppState) -> Self {
        Self { paths: paths(st), jobs: st.jobs.clone() }
    }
}

pub async fn asr_options(
    State(st): State<ReferenceState>, Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    card_options(st.paths, query, recognition::reference_asr_options).await
}

// Check the library's recording and sidecar slots without streaming the audio
// through the revision hasher while the nonblocking reader lock is held.
fn options_snapshot(dir: &Path, name: &str) -> Result<(PathBuf, lib::VoiceCard), String> {
    let _guard = read_lock(dir, name)?;
    let _visible = lib::published(dir, name)?;
    let readable = |path: &Path| -> Result<bool, String> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => std::fs::File::open(path).map(|_| true).map_err(|e| e.to_string()),
            Ok(_) => Err(lib::CHANGED.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    };
    let mut audio = None;
    for ext in lib::AUDIO_EXTS {
        let path = dir.join(format!("{name}.{ext}"));
        if readable(&path)? && audio.replace(path).is_some() {
            return Err(lib::CHANGED.into());
        }
        readable(&dir.join(format!("{name}.{ext}.txt")))?;
        readable(&dir.join(format!("{name}.{}.txt", ext.to_ascii_uppercase())))?;
    }
    for ext in ["txt", "lab", "json"] {
        readable(&dir.join(format!("{name}.{ext}")))?;
    }
    ref_selection::reference_words(dir, name)?;
    Ok((audio.ok_or(lib::CHANGED)?, lib::read_card(dir, name)?))
}

async fn card_options(
    p: VoicePaths, query: std::collections::HashMap<String, String>,
    discover: impl FnOnce(&Path, &Path, &str) -> Result<Value, String> + Send + 'static,
) -> Response {
    let name = match lib::check_name(query.get("name").map_or("", String::as_str)) {
        Ok(n) => n,
        Err(e) => return bad(e),
    };
    if let Err(response) = require_audio(&p.voices_dir, &name) {
        return response;
    }
    let result = tokio::task::spawn_blocking(move || {
        let (audio, card) = options_snapshot(&p.voices_dir, &name)?;
        let options = discover(&p.repo_root, &p.models_root, &card.lang)?;
        if options_snapshot(&p.voices_dir, &name)? != (audio, card) {
            return Err(lib::CHANGED.to_string());
        }
        Ok(options)
    }).await;
    match joined(result) {
        Ok(Ok(options)) => ([ (header::CACHE_CONTROL, "no-store") ], Json(options)).into_response(),
        Ok(Err(_)) => bad(lib::CHANGED),
        Err(response) => response,
    }
}

pub async fn transcribe(State(st): State<ReferenceState>, Json(body): Json<Value>) -> Response {
    submit_transcription(&st, &body, recognition::transcribe_reference).await
}

async fn submit_transcription(st: &ReferenceState, body: &Value, recognize: voice_jobs::ReferenceAsr) -> Response {
    let name = match exact_name(body, "name") {
        Ok(n) => n,
        Err(e) => return bad(e),
    };
    let requested = match recognition::parse_reference_asr(body.get("asr")) {
        Ok(id) => id,
        Err(e) => return bad(e),
    };
    enqueue_voice(st.paths.clone(), &st.jobs, jobs::JobKind::VoiceTranscript, name, false, Some(CardRequest { requested, recognize })).await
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
    let expected = match queued_revision(p.voices_dir.clone(), name.clone()).await {
        Ok(rev) => rev,
        Err(r) => return r,
    };
    let limit = body.get("db").and_then(Value::as_f64).filter(|d| *d > 0.0).map(|d| d.min(100.0) as f32);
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
    if let Err(response) = require_audio(&dir, &name) {
        return response;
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
        lib::published(&dir, &from)?;
        lib::published(&dir, &to)?;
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
            lib::published(&dir, name)?;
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
            jobs_started.push(job_id(enqueue_expected(paths(&st), &st.jobs, jobs::JobKind::VoiceClean, n.clone(), want_transcribe, revision, None).await).await);
        } else if want_transcribe {
            jobs_started.push(job_id(enqueue_expected(paths(&st), &st.jobs, jobs::JobKind::VoiceTranscript, n.clone(), false, revision, None).await).await);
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

// A first writer can initialize a loose library while the plan is being built.
fn with_export_read<T>(dir: &Path, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let initialized = || dir.join(lib::WORK).try_exists().map_err(|e| e.to_string());
    let loose = !initialized()?;
    let result = read();
    if loose && initialized()? {
        return Err(lib::CHANGED.into());
    }
    result
}

fn write_voice_zip(
    dir: &Path, names: &[String], output: &mut (impl Read + Write + Seek),
) -> Result<u64, String> {
    with_export_read(dir, || {
        for name in names {
            if lib::check_name(name)? != *name {
                return Err(t!("voices-bad-name"));
            }
            lib::published(dir, name)?;
        }
        let plan = super::zip_plan::Plan::build(dir, names)?;
        let mut zip = zip::ZipWriter::new(&mut *output);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut entries = Vec::new();
        plan.read(|path, size, reader| {
            zip.start_file(path, options.large_file(size >= u32::MAX as u64)).map_err(|e| format!("{path}: {e}"))?;
            #[cfg(test)]
            if entries.len() == 1 {
                super::checked_zip::failpoint("voice-export-write")?;
            }
            let copied = std::io::copy(reader, &mut zip).map_err(|e| format!("{path}: {e}"))?;
            if copied != size {
                return Err(lib::CHANGED.into());
            }
            entries.push((path.to_owned(), size));
            Ok(())
        })?;
        let finished = zip.finish().map_err(|e| e.to_string())?;
        finished.flush().map_err(|e| e.to_string())?;
        let length = finished.stream_position().map_err(|e| e.to_string())?;
        if finished.seek(std::io::SeekFrom::End(0)).map_err(|e| e.to_string())? != length {
            return Err(lib::CHANGED.into());
        }
        let mut archive = super::checked_zip::CheckedZip::new(finished)?;
        let owners: std::collections::BTreeSet<_> = archive.voice_entries()?.into_iter()
            .map(|(_, stem, _)| stem).collect();
        if archive.names().len() != entries.len() || owners.len() != plan.names().count()
            || plan.names().any(|name| !owners.contains(name)) {
            return Err(lib::CHANGED.into());
        }
        for (path, size) in entries {
            if archive.copy_voice(&path, std::io::sink())? != size {
                return Err(format!("{path}: invalid ZIP entry size"));
            }
        }
        Ok(length)
    })
}

/// Архив выбранных голосов со всеми их файлами и родителями вариантов.
pub fn export_zip(dir: &Path, names: &[String]) -> Result<Vec<u8>, String> {
    let mut output = std::io::Cursor::new(Vec::new());
    write_voice_zip(dir, names, &mut output)?;
    Ok(output.into_inner())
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

#[derive(Default)]
struct VoiceBundle {
    files: std::collections::BTreeMap<String, (PathBuf, u64)>,
    variant: bool,
    transcript: Option<blake3::Hash>,
}

struct StagedVoiceFile {
    ext: String,
    path: PathBuf,
    size: u64,
    digest: String,
}

pub(crate) struct PreparedVoiceArchive {
    stage: tempfile::TempDir,
    pub(crate) names: std::collections::BTreeMap<String, String>,
    pub(crate) added: Vec<(String, String)>,
    pub(crate) same: Vec<String>,
    pub(crate) reused: std::collections::BTreeMap<String, String>,
    reuse_files: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    files: std::collections::BTreeMap<String, Vec<StagedVoiceFile>>,
}

fn staged_card(path: &Path) -> Result<lib::VoiceCard, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn prepare_voice_archive<R: Read + Seek>(
    dir: &Path, reader: R,
) -> Result<PreparedVoiceArchive, String> {
    use super::checked_zip::{CheckedZip, portable_keys};

    let mut archive = CheckedZip::new(reader)?;
    let entries = archive.voice_entries()?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stage = super::checked_zip::private_stage(Some(dir))?;
    let install = stage.path().join("install");
    let mut groups = std::collections::BTreeMap::<String, VoiceBundle>::new();
    for (index, (entry, owner, ext)) in entries.into_iter().enumerate() {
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
                let card = staged_card(&path).map_err(|e| format!("{entry}: {e}"))?;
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

    let (occupied, audio_stems) = lib::occupied_names_readonly(dir)?;
    let ambiguous = super::checked_zip::ambiguous_slots(audio_stems.iter().map(String::as_str));
    let mut reserved = occupied.clone();
    reserved.extend(groups.keys().flat_map(|stem| portable_keys(&lib::sanitize(stem))));
    let mut targets = std::collections::BTreeMap::<String, String>::new();
    let mut same = Vec::new();
    let mut reused = std::collections::BTreeMap::new();
    let mut reuse_files = std::collections::BTreeMap::new();
    let mut external_parents = std::collections::BTreeSet::new();
    let mut rewritten_cards = std::collections::BTreeMap::new();
    order.sort_by_key(|(_, bundle, _, _)| bundle.variant);
    for (stem, bundle, audio, size) in order {
        let name = lib::sanitize(&stem);
        let mut card = bundle.files.get("json").map(|(path, _)| staged_card(path)).transpose()?.unwrap_or_default();
        let parent = &mut card.variant_of;
        if !parent.is_empty() {
            if groups.get(parent).is_some_and(|group| group.variant) {
                return Err(format!("{stem}: invalid variant"));
            }
            if let Some(target) = targets.get(parent) {
                if target.as_str() != parent.as_str() {
                    parent.clone_from(target);
                    rewritten_cards.insert(stem.clone(), target.clone());
                }
            } else if external_parents.insert(parent.clone()) {
                if !audio_stems.contains(parent.as_str()) || lib::audio_path(dir, parent).is_none() {
                    return Err(format!("{stem}: missing variant parent {parent}"));
                }
                let before = lib::voice_revision_readonly(dir, parent)?;
                if !lib::read_card(dir, parent)?.variant_of.is_empty() {
                    return Err(format!("{stem}: missing variant parent {parent}"));
                }
                lib::check_reuse(dir, parent, &ambiguous)?;
                let mut expected = std::collections::BTreeMap::new();
                for file in super::namespace::family_files(dir, parent)? {
                    let digest = lib::audio_revision(&dir.join(&file))?;
                    expected.insert(file, digest);
                }
                reuse_files.insert(parent.clone(), expected);
                let after = lib::voice_revision_readonly(dir, parent)?;
                if after != before {
                    return Err(lib::CHANGED.into());
                }
                if reused.insert(parent.clone(), after.clone()).is_some_and(|old| old != after) {
                    return Err(lib::CHANGED.into());
                }
            }
        }
        let existing = audio_stems.contains(&name) && !super::namespace::pending(dir, &name)?;
        let same_revision = if existing {
            let before = lib::voice_revision_readonly(dir, &name)?;
            if lib::matches_reference(dir, &name, audio, size, bundle.transcript, &card)? {
                lib::check_reuse(dir, &name, &ambiguous)?;
                let mut expected = std::collections::BTreeMap::new();
                for (ext, (path, _)) in &bundle.files {
                    expected.insert(format!("{name}.{ext}"), lib::audio_revision(path)?);
                }
                let exact = matches_bundle(dir, &name, &expected)?;
                let after = lib::voice_revision_readonly(dir, &name)?;
                if after != before {
                    return Err(lib::CHANGED.into());
                }
                if exact {
                    reuse_files.insert(name.clone(), expected);
                    Some(after)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let target = if let Some(revision) = same_revision {
            if reused.insert(name.clone(), revision.clone()).is_some_and(|old| old != revision) {
                return Err(lib::CHANGED.into());
            }
            same.push(stem.clone());
            name
        } else if super::namespace::keys(&name).any(|key| occupied.contains(&key))
            || super::namespace::pending(dir, &name)? || lib::audio_path(dir, &name).is_some() {
            reserved.extend(super::namespace::keys(&name));
            super::namespace::allocate(dir, &name, &reserved)?
        } else {
            name
        };
        lib::check_reuse(dir, &target, &ambiguous)?;
        reserved.extend(super::namespace::keys(&target));
        targets.insert(stem, target);
    }
    same.sort();

    std::fs::create_dir(&install).map_err(|e| format!("{}: {e}", install.display()))?;
    let mut added = Vec::new();
    let mut files = std::collections::BTreeMap::new();
    #[cfg(test)]
    let mut remaining_writes = groups.iter()
        .filter(|(stem, _)| same.binary_search(stem).is_err())
        .map(|(_, bundle)| bundle.files.len())
        .sum::<usize>();
    for (stem, bundle) in groups {
        if same.binary_search(&stem).is_ok() {
            continue;
        }
        let target = targets[&stem].clone();
        let rewritten_parent = rewritten_cards.get(&stem);
        let mut staged = Vec::new();
        for (ext, (source, size)) in bundle.files {
            #[cfg(test)]
            {
                remaining_writes -= 1;
                if remaining_writes == 0 {
                    crate::voices::checked_zip::failpoint("voice-last-file")?;
                }
            }
            let path = install.join(format!("{target}.{ext}"));
            let size = if let Some(parent) = rewritten_parent.filter(|_| ext == "json") {
                let mut original: Value = serde_json::from_reader(BufReader::new(
                    std::fs::File::open(&source).map_err(|e| format!("{}: {e}", source.display()))?,
                )).map_err(|e| format!("{}: {e}", source.display()))?;
                if let Some(object) = original.as_object_mut() {
                    object.insert("variant_of".into(), Value::String(parent.clone()));
                } else {
                    original = serde_json::to_value(staged_card(&source)?).map_err(|e| e.to_string())?;
                }
                let output = std::fs::File::create_new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                serde_json::to_writer(output, &original).map_err(|e| format!("{}: {e}", path.display()))?;
                std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?.len()
            } else {
                std::fs::rename(&source, &path).map_err(|e| format!("{}: {e}", path.display()))?;
                size
            };
            let digest = lib::audio_revision(&path)?;
            staged.push(StagedVoiceFile { ext, path, size, digest });
        }
        files.insert(target.clone(), staged);
        added.push((stem, target));
    }
    Ok(PreparedVoiceArchive { stage, names: targets, added, same, reused, reuse_files, files })
}

fn matches_bundle(dir: &Path, name: &str, expected: &std::collections::BTreeMap<String, String>) -> Result<bool, String> {
    let files = super::namespace::family_files(dir, name)?;
    if files.iter().ne(expected.keys()) {
        return Ok(false);
    }
    for (file, digest) in expected {
        if lib::audio_revision(&dir.join(file))? != *digest {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn import_zip_with<R: Read + Seek, T>(
    dir: &Path, reader: R, finish: impl FnOnce(Vec<(String, String)>, Vec<String>) -> Result<T, String>,
) -> Result<T, String> {
    let prepared = prepare_voice_archive(dir, reader)?;
    commit_voice_archive(dir, prepared, finish)
}

pub(crate) fn commit_voice_archive<T>(
    dir: &Path, prepared: PreparedVoiceArchive,
    finish: impl FnOnce(Vec<(String, String)>, Vec<String>) -> Result<T, String>,
) -> Result<T, String> {
    let _reused = super::namespace::writers(dir, prepared.reused.keys().map(String::as_str))?;
    let _batch = lib::lock(dir, lib::ARCHIVE_LOCK)?;
    lib::recover_publication(dir)?;
    let (occupied, audio_stems) = lib::occupied_names(dir)?;
    let ambiguous = super::checked_zip::ambiguous_slots(audio_stems.iter().map(String::as_str));
    let mut reserved = std::collections::BTreeSet::new();
    for (_, target) in &prepared.added {
        let keys: Vec<_> = super::namespace::keys(target).collect();
        if keys.iter().any(|key| occupied.contains(key) || reserved.contains(key))
            || lib::audio_path(dir, target).is_some() {
            return Err(lib::CHANGED.into());
        }
        reserved.extend(keys);
        lib::check_reuse(dir, target, &ambiguous)?;
    }
    let PreparedVoiceArchive { stage, added, same, reused, reuse_files, files, .. } = prepared;
    // Keep the private staging directory alive until every file has been copied
    // into the verified library transaction.
    let mut commits = Vec::new();
    let mut plan = Vec::new();
    for (source, target) in added {
        let staged = files.get(&target).ok_or_else(|| format!("missing staged voice: {target}"))?;
        let sources = staged.iter().map(|file| {
            let input = std::fs::File::open(&file.path).map_err(|e| format!("{}: {e}", file.path.display()))?;
            Ok((file.ext.as_str(), input, file.size))
        });
        let commit = lib::prepare_import(dir, &target, sources)?;
        if commit.digests().ne(staged.iter().map(|file| file.digest.as_str())) {
            return Err(lib::CHANGED.into());
        }
        commits.push(commit);
        plan.push((source, target));
    }
    lib::commit_imports(dir, commits, |mut installed| {
        installed.extend(reused.clone());
        with_voice_revisions(dir, installed, || {
            for name in reused.keys() {
                lib::check_reuse(dir, name, &ambiguous)?;
                let expected = reuse_files.get(name).ok_or(lib::CHANGED)?;
                if !matches_bundle(dir, name, expected)? {
                    return Err(lib::CHANGED.into());
                }
            }
            finish(plan, same)
        })
    }).map_err(|mut error| {
        if error.contains("; rollback ") {
            error.push_str(&format!("; recovery: {}", stage.keep().join("install").display()));
            tracing::error!("voice archive: {error}");
        }
        error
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
        super::namespace::ownership(dir, &name)?;
        if lib::installed_revision(dir, &name)? != revision {
            return Err(lib::CHANGED.into());
        }
        if moves.is_none() {
            pins.push(guard);
        }
    }
    finish()
}

fn export_zip_to(dir: &Path, names: &[String], path: &Path) -> Result<u64, String> {
    let parent = path.parent().ok_or("invalid export path")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let length = write_voice_zip(dir, names, tmp.as_file_mut())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(length)
}

/// POST /voices/export {names, path?} — ZIP выбранных голосов: ответом или файлом по пути (для агента).
pub async fn export(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(names) = body.get("names").and_then(Value::as_array)
        .and_then(|items| items.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>())
    else { return bad(t!("voices-bad-name")) };
    if names.is_empty() {
        return bad("no voices chosen");
    }
    let target = body.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
    let dir = st.voices_dir.clone();
    if let Some(target) = target {
        let path = target.clone();
        let made = tokio::task::spawn_blocking(move || export_zip_to(&dir, &names, &path)).await;
        return match joined(made) {
            Ok(Ok(length)) => Json(json!({ "path": target.to_string_lossy(), "bytes": length })).into_response(),
            Ok(Err(e)) => bad(format!("{}: {e}", target.display())),
            Err(r) => r,
        };
    }
    let made = joined(tokio::task::spawn_blocking(move || export_zip(&dir, &names)).await);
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
        Ok(Err(e)) => bad(lib::install_error(&st.voices_dir, e)),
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

    #[test]
    fn pending_parent_blocks_sample_export_and_selection_until_publication() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        std::fs::create_dir(dir.join(".work")).unwrap();
        std::fs::write(dir.join("Shared.wav"), b"shared").unwrap();
        std::fs::write(dir.join("Soft.wav"), b"variant").unwrap();
        std::fs::write(dir.join("Soft.json"), br#"{"variant_of":"Anna","variant":"soft"}"#).unwrap();
        let marker = dir.join(".work/Anna.pending");
        std::fs::write(&marker, [1]).unwrap();
        for copied in [false, true] {
            if copied {
                std::fs::write(dir.join("Anna.wav"), b"recording").unwrap();
            }
            for name in ["Anna", "Soft"] {
                assert_eq!(sample_source(&dir, name, false).unwrap_err().status(), StatusCode::CONFLICT);
                assert_eq!(export_zip(&dir, &[name.into()]).unwrap_err(), lib::CHANGED);
                assert_eq!(lib::delete(&dir, name).unwrap_err(), lib::CHANGED);
            }
            assert_eq!(lib::free_name(&dir, "Anna"), "Anna 2");
            assert_eq!(lib::default_voice(&dir, "auto", false).as_deref(), Some("Shared"));
            assert!(sample_source(&dir, "Shared", false).is_ok());
            assert_eq!(listing(&dir)["voices"].as_array().unwrap().len(), 1);
        }
        std::fs::write(marker, []).unwrap();
        assert_eq!(lib::list(&dir).0.len(), 3);
        assert!(sample_source(&dir, "Anna", false).is_ok());
        export_zip(&dir, &["Soft".into()]).unwrap();
    }

    async fn response_json(response: Response) -> Value {
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn reference_handlers_discover_and_reject_invalid_requests_without_jobs() {
        const CHILD: &str = "SPEECH_TEST_REFERENCE_HANDLERS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "voices::api::tests::reference_handlers_discover_and_reject_invalid_requests_without_jobs",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove("SPEECH_STUDIO_MODELS_ROOT")
                .env_remove("SPEECH_STUDIO_VOICES")
                .env_remove("SPEECH_STUDIO_AUDIOCPP_SERVER")
                .env_remove("SPEECH_STUDIO_CRISPERWHISPER")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{stdout}\n{}", String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        // Only construct the state extracted by the handlers. AppState startup probes devices.
        assert!(std::env::var_os("SPEECH_STUDIO_MODELS_ROOT").is_none());
        assert!(std::env::var_os("SPEECH_STUDIO_VOICES").is_none());
        let root = tempfile::tempdir().unwrap();
        let paths = VoicePaths {
            repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
        };
        std::fs::create_dir_all(&paths.models_root).unwrap();
        std::fs::create_dir_all(&paths.voices_dir).unwrap();
        std::fs::write(paths.models_root.join("active.json"), r#"{"asr_backend":"cpu"}"#).unwrap();
        let st = test_state(&paths);
        wavio::write_mono_f32(&paths.voices_dir.join("A.wav"), &[0.2; 1600], 16_000).unwrap();
        lib::write_card(&paths.voices_dir, "A", &lib::VoiceCard {
            lang: "RU".into(), ..Default::default()
        }).unwrap();
        let before = lib::voice_revision(&paths.voices_dir, "A").unwrap();
        let options = |name: &str| asr_options(State(st.clone()), Query([("name".into(), name.to_owned())].into()));
        let response = options("A").await;
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response_json(response).await, json!({"language":"ru","models":[],"preferred":null}));

        async fn assert_problem(response: Response, status: StatusCode, code: &str, detail: String) {
            assert_eq!(response.status(), status);
            let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"error":code,"detail":detail}));
        }

        let invalid = StatusCode::BAD_REQUEST;
        assert_problem(options("../A").await, invalid, "bad_request", t!("voices-bad-name")).await;
        assert_problem(options("B").await, StatusCode::NOT_FOUND, "voice_missing",
            t!("voice-missing", name = "B".to_string())).await;
        for asr in [json!(null), json!(false), json!(""), json!("whisper")] {
            let transcription = transcribe(State(st.clone()), Json(json!({"name":"A","asr":asr}))).await;
            assert_problem(transcription, invalid, "bad_request", t!("voice-reference-asr-invalid")).await;
            let selection = ref_select(State(st.clone()), Json(json!({"name":"A","source":"current","asr":asr}))).await;
            assert_problem(selection, invalid, "bad_request", t!("voice-reference-asr-invalid")).await;
        }
        let missing_source = ref_select(State(st.clone()), Json(json!({"name":"A","asr":"auto"}))).await;
        assert_problem(missing_source, invalid, "bad_request", t!("voice-ref-invalid")).await;
        let missing_index = ref_apply(State(st.clone()), Json(json!({"name":"A","job_id":"job","start":0,"end":1}))).await;
        assert_problem(missing_index, invalid, "bad_request", t!("voice-ref-invalid")).await;
        assert!(st.jobs.list(None).await.is_empty());
        assert_eq!(lib::voice_revision(&paths.voices_dir, "A").unwrap(), before);
    }

    #[tokio::test]
    async fn completion_callback_distinguishes_recognition_saved_times_and_project_analysis() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        lib::patch_card(dir, "A", &lib::voice_revision(dir, "A").unwrap(), &json!({"lang":"ru"})).unwrap();
        let mut st = test_state(&p);
        let (send, observed) = std::sync::mpsc::channel();
        st.jobs = jobs::JobQueue::with_completion_observer(move |completion| {
            send.send((completion.job_id.clone(), completion.kind, completion.status, completion.actual_models())).unwrap();
        });
        let mut expected = Vec::new();
        let mut body = json!({"name":"A","source":"current"});
        for (requested, models) in [
            (None, vec![]),
            (Some("auto"), vec!["asr:crisperwhisper-turbo".to_string()]),
            (Some("nemotron"), vec!["asr:nemotron-3.5-int8".to_string()]),
        ] {
            if let Some(id) = requested {
                body["asr"] = json!(id);
            }
            let job = response_json(submit_selection(&st, &body, convert_wav, recognize_test).await).await;
            let done = st.jobs.wait(job["job_id"].as_str().unwrap(), 5).await.unwrap();
            assert_eq!(done["status"], "done");
            assert_eq!(done["kind"], jobs::JobKind::Analyze.as_str());
            expected.push((job["job_id"].as_str().unwrap().to_owned(), jobs::JobKind::Analyze, jobs::JobStatus::Done, Some(models)));
            assert_eq!(done["result"].get("asr").is_some(), requested.is_some());
        }
        for (request, id, model) in [
            ("nemotron", "nemotron", "asr:nemotron-3.5-int8"),
            ("auto", "crisperwhisper-turbo", "asr:crisperwhisper-turbo"),
        ] {
            let body = json!({"name":"A","asr":request});
            let job = response_json(submit_transcription(&st, &body, recognize_test).await).await;
            let done = st.jobs.wait(job["job_id"].as_str().unwrap(), 5).await.unwrap();
            assert_eq!(done["result"]["asr"]["id"], id);
            assert_eq!(done["kind"], jobs::JobKind::VoiceTranscript.as_str());
            expected.push((job["job_id"].as_str().unwrap().to_owned(), jobs::JobKind::VoiceTranscript,
                jobs::JobStatus::Done, Some(vec![model.to_owned()])));
        }
        let (normal, result) = st.jobs.enqueue_awaitable(jobs::JobMeta::new(jobs::JobKind::Analyze, None),
            Box::new(|_| Ok(json!({"asr":{"id":"nemotron"}})))).await.unwrap();
        result.await.unwrap().unwrap();
        expected.push((normal, jobs::JobKind::Analyze, jobs::JobStatus::Done, None));
        assert_eq!(observed.try_iter().collect::<Vec<_>>(), expected);
    }

    #[tokio::test]
    async fn terminal_receipts_belong_to_the_job_not_the_voice_or_configured_engine() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let config = r#"{"asr_engine":"parakeet","asr_backend":"cpu","higgs_ref_secs":"2"}"#;
        std::fs::write(dir.join("active.json"), config).unwrap();
        lib::patch_card(dir, "A", &lib::voice_revision(dir, "A").unwrap(), &json!({"lang":"ru"})).unwrap();
        let st = test_state(&p);
        let manual = json!({"name":"A","asr":"nemotron"});
        let job = response_json(submit_transcription(&st, &manual, recognize_test).await).await;
        let transcription_id = job["job_id"].as_str().unwrap();
        let transcription = st.jobs.wait(transcription_id, 5).await.unwrap();
        assert_eq!(transcription["status"], "done");
        assert_eq!(transcription["result"]["asr"], json!({"id":"nemotron","label":"actual","language":"ru"}));
        let revision = lib::voice_revision(dir, "A").unwrap();
        assert_eq!(transcription["result"]["revision"], revision);

        let mut body = json!({"name":"A","source":"current"});
        let saved = response_json(submit_selection(&st, &body, convert_wav, |_, _, _, _, _, _| {
            panic!("saved timings must not invoke recognition")
        }).await).await;
        let saved_id = saved["job_id"].as_str().unwrap();
        let reused = st.jobs.wait(saved_id, 5).await.unwrap();
        assert_eq!(reused["status"], "done");
        assert_eq!(reused["result"]["candidates"][0]["text"], "new");
        assert!(reused["result"].get("asr").is_none());

        body["asr"] = json!("auto");
        let auto = response_json(submit_selection(&st, &body, convert_wav, recognize_test).await).await;
        let auto_id = auto["job_id"].as_str().unwrap();
        let recognized = st.jobs.wait(auto_id, 5).await.unwrap();
        assert_eq!(recognized["status"], "done");
        assert_eq!(recognized["result"]["asr"], json!({"id":"crisperwhisper-turbo","label":"actual","language":"ru"}));
        assert_eq!(recognized["result"]["audio_revision"], reused["result"]["audio_revision"]);
        for (id, done) in [(transcription_id, transcription), (saved_id, reused), (auto_id, recognized)] {
            let replay = st.jobs.subscribe(id).await.unwrap();
            assert!(replay.terminal);
            assert_eq!(replay.first.unwrap(), json!({"type":"done","result":done["result"]}));
        }
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), revision);
        assert_eq!(std::fs::read_to_string(dir.join("active.json")).unwrap(), config);
    }

    #[tokio::test]
    async fn agent_preview_hands_recognition_to_a_new_window_selection_without_granting_apply() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        lib::patch_card(dir, "A", &lib::voice_revision(dir, "A").unwrap(), &json!({"lang":"ru"})).unwrap();
        let st = test_state(&p);
        let before = lib::voice_revision(dir, "A").unwrap();
        let actor = |id: &str| crate::app::RequestContext::new(id.into(), None);
        let select = |body: Value| {
            let st = &st;
            async move {
                response_json(submit_selection(st, &body, convert_wav, recognize_test).await).await
            }
        };
        let preview = actor("agent").run(select(json!({"name":"A","source":"auto","asr":"nemotron"}))).await;
        assert_eq!(preview["handoff"]["preview_only"], true);
        assert_eq!(preview["handoff"]["recognised"], "voice_editor");
        let done = st.jobs.wait(preview["job_id"].as_str().unwrap(), 5).await.unwrap();
        let result = &done["result"];
        let apply = |job: &Value, result: &Value| {
            let candidate = &result["candidates"][0];
            apply_request(&st, json!({"name":"A","source":result["source"],"expected_revision":result["revision"],
                "start":candidate["start"],"end":candidate["end"],"job_id":job["job_id"],"index":0}), convert_wav, cut_wav)
        };
        for id in ["agent", "window:editor"] {
            assert_changed(actor(id).run(apply(&preview, result)).await).await;
        }
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        actor("window:editor").run(async {
            let job = select(json!({"name":result["name"], "source":result["source"], "asr":result["asr"]["id"]})).await;
            assert!(job.get("handoff").is_none());
            assert_ne!(job["job_id"], preview["job_id"]);
            let reviewed = st.jobs.wait(job["job_id"].as_str().unwrap(), 5).await.unwrap();
            assert_eq!(reviewed["result"]["candidates"], result["candidates"]);
            let saved = response_json(apply(&job, &reviewed["result"]).await).await;
            assert_eq!(saved["voice"]["transcript"], "new");
        }).await;
    }

    #[tokio::test]
    async fn selection_is_bound_to_the_window_job_source_and_exact_server_candidate() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let st = test_state(&p);
        lib::patch_card(dir,"A",&lib::voice_revision(dir,"A").unwrap(), &json!({"lang":"ru"})).unwrap();
        for body in [json!({"name":"A"}), json!({"name":"A","source":"invalid"}),
            json!({"name":"A","source":"auto","asr":null}), json!({"name":"../A","source":"current"})] {
            let response = submit_selection(&st, &body, ref_selection::convert, recognition::transcribe_reference).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        assert!(st.jobs.list(None).await.is_empty());
        let scope = |actor: &str| crate::app::RequestContext::new(actor.into(), None);
        let apply = |body| apply_request(&st, body, convert_wav, cut_wav);
        let before = lib::voice_revision(dir,"A").unwrap();
        scope("window:first").run(async {
            let job = submit_selection(&st, &json!({"name":"A","source":"current","asr":"nemotron"}), convert_wav, recognize_test).await;
            let id = response_json(job).await["job_id"].as_str().unwrap().to_owned();
            let done = st.jobs.wait(&id, 5).await.unwrap();
            assert_eq!(done["status"], "done", "{done}");
            assert!(done["pid"].is_null());
            assert!(!done.to_string().contains("window:first"));
            let result = &done["result"];
            assert_eq!(result["asr"]["id"], "nemotron");
            assert_eq!(result["candidates"][0]["text"], "new");
            assert_eq!(before, lib::voice_revision(dir,"A").unwrap());
            let mut body = json!({"name":"A","source":"current","expected_revision":result["revision"],
                "job_id":id,"index":0,"start":result["candidates"][0]["start"],"end":result["candidates"][0]["end"],
                "text":"fake","words":[]});
            for key in ["job_id","index","source","expected_revision"] {
                let mut bad = body.clone();
                bad.as_object_mut().unwrap().remove(key);
                assert_eq!(apply(bad).await.status(), StatusCode::BAD_REQUEST);
            }
            for index in [json!(-1), json!(0.1), json!("0")] {
                let mut bad = body.clone();
                bad["index"] = index;
                assert_eq!(apply(bad).await.status(), StatusCode::BAD_REQUEST);
            }
            for (key, value) in [("source",json!("original")),("job_id",json!("expired")),("index",json!(99)),("end",json!(2.249))] {
                let mut other = body.clone();
                other[key] = value;
                assert_changed(apply(other).await).await;
            }
            for actor in ["agent", "window:other", "api"] {
                assert_changed(scope(actor).run(apply(body.clone())).await).await;
            }
            let forged = result.clone();
            let other = st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Analyze,None), Box::new(move |_| Ok(forged))).await.unwrap();
            st.jobs.wait(&other,5).await.unwrap();
            let mut fake = body.clone();
            fake["job_id"] = json!(other);
            assert_changed(apply(fake).await).await;
            let failed = apply_request(&st,body.clone(),convert_wav,|_,_,_,_| Err("cut failed".into())).await;
            assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
            assert_eq!(before, lib::voice_revision(dir,"A").unwrap());
            for extra in ["A.mp3", "A.words.wav"] {
                std::fs::write(dir.join(extra), b"ambiguous").unwrap();
                assert_changed(apply(body.clone()).await).await;
                std::fs::remove_file(dir.join(extra)).unwrap();
                assert_eq!(before, lib::voice_revision(dir, "A").unwrap());
            }
            body["keep_as"] = json!("B");
            let saved = response_json(apply(body.clone()).await).await;
            assert_eq!(saved["voice"]["transcript"],"new");
            assert_eq!(saved["voice"]["card"]["variant_of"],"A");
            assert_eq!(lib::read_words(dir,"B").unwrap()[0].word,"new");
            assert_eq!(before, lib::voice_revision(dir,"A").unwrap());
            body.as_object_mut().unwrap().remove("keep_as");
            st.jobs.expire_voice_selection(&id).await;
            assert_changed(apply(body.clone()).await).await;
            assert!(st.jobs.snapshot(&id).await.is_none());
            let new = submit_selection(&st, &json!({"name":"A","source":"current","asr":"nemotron"}), convert_wav, recognize_test).await;
            body["job_id"] = response_json(new).await["job_id"].clone();
            st.jobs.wait(body["job_id"].as_str().unwrap(),5).await.unwrap();
            wavio::write_mono_f32(&dir.join("A.wav"), &vec![0.4; 48000], 16000).unwrap();
            assert_changed(apply(body).await).await;
        }).await;
    }

    #[tokio::test]
    async fn selection_without_stored_times_is_private_until_applied_and_cancellable() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let st = test_state(&p);
        lib::patch_card(dir,"A",&lib::voice_revision(dir,"A").unwrap(), &json!({"lang":"zh"})).unwrap();
        std::fs::remove_file(dir.join("A.words.json")).unwrap();
        let before = lib::voice_revision(dir,"A").unwrap();
        let request = json!({"name":"A","source":"auto"});
        let (send, receive) = std::sync::mpsc::channel();
        let blocker = st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Analyze,None), Box::new(move |_| {
            receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            Ok(json!({}))
        })).await.unwrap();
        let window = || crate::app::RequestContext::new("window:mine".into(), None);
        let queued = response_json(window().run(submit_selection(&st, &request, convert_wav, recognize_test)).await).await;
        let id = queued["job_id"].as_str().unwrap();
        st.jobs.cancel(id).await.unwrap();
        send.send(()).unwrap();
        st.jobs.wait(&blocker,5).await.unwrap();
        assert_eq!(st.jobs.snapshot(id).await.unwrap()["status"], "cancelled");
        window().run(async {
            let job = response_json(submit_selection(&st,&request,convert_wav,recognize_test).await).await;
            let done = st.jobs.wait(job["job_id"].as_str().unwrap(),5).await.unwrap();
            let result = &done["result"];
            assert_eq!(result["asr"]["language"],"zh");
            assert_eq!(before, lib::voice_revision(dir,"A").unwrap());
            let candidate = &result["candidates"][0];
            let body = json!({"name":"A","source":"current","expected_revision":result["revision"],
                "job_id":job["job_id"],"index":0,"start":candidate["start"],"end":candidate["end"]});
            let mut cancelled = body.clone();
            cancelled["job_id"] = json!(id);
            assert_changed(apply_request(&st, cancelled, convert_wav, cut_wav).await).await;
            assert_eq!(before, lib::voice_revision(dir, "A").unwrap());
            let saved = response_json(apply_request(&st,body.clone(),convert_wav,cut_wav).await).await;
            assert_eq!(saved["voice"]["transcript"],candidate["text"]);
            assert_eq!(lib::voice_revision(&dir.join(".originals"),"A").unwrap(),before);
            assert_changed(apply_request(&st,body,convert_wav,cut_wav).await).await;
        }).await;
    }

    fn test_state(p: &VoicePaths) -> ReferenceState {
        ReferenceState { paths: p.clone(), jobs: jobs::JobQueue::new() }
    }

    fn recognize_test(
        _: &Path, _: &Path, _: &Path, lang: &str, _: &str, requested: Option<&str>,
    ) -> Result<(recognition::Heard, Value), String> {
        if lang.is_empty() {
            return Err(t!("voice-reference-language-needed"));
        }
        let words = vec![crate::voices::ref_pick::Word { word:"new".into(), start:0.25, end:2.25 }];
        Ok((recognition::Heard { text:"new".into(), words },
            json!({"id":requested.unwrap_or("crisperwhisper-turbo"),"label":"actual","language":lang})))
    }

    #[tokio::test]
    async fn discovery_rejects_broken_library_slots_before_and_after_model_lookup() {
        for extra in ["A.mp3", "A.lab"] {
            for during in [false, true] {
                let (tmp, p) = fixture();
                let break_slot = move |dir: &Path| {
                    if extra == "A.mp3" {
                        std::fs::write(dir.join(extra), b"second recording").unwrap();
                    } else {
                        std::fs::create_dir(dir.join(extra)).unwrap();
                    }
                };
                if !during {
                    break_slot(tmp.path());
                }
                let response = card_options(p, [("name".into(), "A".into())].into(), move |dir, _, _| {
                    assert!(during);
                    break_slot(dir);
                    Ok(json!({}))
                }).await;
                assert_changed(response).await;
                assert_eq!(listing(tmp.path())["broken"][0]["name"], "A");
            }
        }
    }

    #[tokio::test]
    async fn discovery_requires_the_same_timing_slots_as_a_transcription_snapshot() {
        for (name, extra) in [
            ("A", "A.words.json"), ("A", "A.words.wav"), ("A", "A.MP3.wav"),
            ("A.words", "A.words.wav"), ("A.MP3", "A.MP3.wav"),
        ] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            std::fs::write(dir.join(extra), b"{").unwrap();
            assert!(lib::Snapshot::capture(dir, name, None).is_err());
            let response = card_options(p, [("name".into(), name.into())].into(),
                |_, _, _| panic!("discovered models for ambiguous timings")).await;
            assert_changed(response).await;
        }
        let (tmp, p) = fixture();
        let response = card_options(p, [("name".into(), "A".into())].into(), |dir, _, _| {
            std::fs::write(dir.join("A.words.json"), b"not words").unwrap();
            Ok(json!({}))
        }).await;
        assert_changed(response).await;
        assert!(lib::Snapshot::capture(tmp.path(), "A", None).is_err());
    }

    #[tokio::test]
    async fn options_share_read_access_but_never_observe_a_half_published_card() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let reader = read_lock(dir, "A").unwrap();
        assert_eq!(listing(dir)["voices"][0]["name"], "A");
        assert_eq!(lib::lock(dir, "A").unwrap_err(), lib::CHANGED);
        drop(reader);
        let writer = lib::lock(dir, "A").unwrap();
        let card = dir.join("A.json");
        let previous = dir.join("previous.json");
        std::fs::rename(&card, &previous).unwrap();
        let response = card_options(p, [("name".into(), "A".into())].into(),
            |_, _, _| panic!("discovered models for a guessed card")).await;
        assert_changed(response).await;
        std::fs::rename(previous, card).unwrap();
        drop(writer);

        let (tmp, p) = fixture();
        let (hold, locked) = std::sync::mpsc::channel();
        let response = card_options(p, [("name".into(), "A".into())].into(), move |dir, _, _| {
            hold.send(lib::lock(dir, "A")?).unwrap();
            Ok(json!({"language":null, "models":[], "preferred":null}))
        }).await;
        let writer = locked.try_recv().unwrap();
        assert_changed(response).await;
        drop(writer);
        drop(tmp);
    }

    #[tokio::test]
    async fn discovery_allows_a_full_listing_and_discards_an_intervening_card_change() {
        let (_tmp, p) = fixture();
        let response = card_options(p, [("name".into(), "A".into())].into(), |dir, _, lang| {
            let voices = listing(dir);
            assert_eq!(voices["voices"][0]["name"], "A");
            let revision = voices["voices"][0]["revision"].as_str().unwrap();
            lib::patch_card(dir, "A", revision, &json!({"lang":"ru"}))?;
            Ok(json!({"language":lang, "models":[], "preferred":null}))
        }).await;
        assert_changed(response).await;
    }

    #[tokio::test]
    async fn options_and_transcription_use_saved_card_and_only_return_actual_receipts() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let st = test_state(&p);
        std::fs::write(dir.join("active.json"), r#"{"asr_backend":"cpu"}"#).unwrap();
        let options = |name: &str| card_options(st.paths.clone(), [("name".into(),name.to_owned())].into(), recognition::reference_asr_options);
        assert_eq!(options("../A").await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(options("B").await.status(), StatusCode::NOT_FOUND);
        assert_eq!(response_json(options("A").await).await, json!({"language":null,"models":[],"preferred":null}));
        for bad in [json!(null), json!(""), json!("whisper"), json!(false)] {
            let r = submit_transcription(&st, &json!({"name":"A","asr":bad}), recognition::transcribe_reference).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        }
        assert!(st.jobs.list(None).await.is_empty());
        let before = lib::voice_revision(dir,"A").unwrap();
        let job = response_json(submit_transcription(&st, &json!({"name":"A"}), recognize_test).await).await;
        let failed = st.jobs.wait(job["job_id"].as_str().unwrap(), 5).await.unwrap();
        assert!(failed.get("error").is_some());
        assert_eq!(lib::voice_revision(dir,"A").unwrap(), before);
        for (raw, lang, asr, id) in [("RU","ru","nemotron","nemotron"),("zh-CN","zh","auto","crisperwhisper-turbo")] {
            let mut card = lib::read_card(dir,"A").unwrap();
            card.lang = raw.into();
            lib::write_card(dir,"A",&card).unwrap();
            assert_eq!(response_json(options("A").await).await["language"], lang);
            let response = submit_transcription(&st, &json!({"name":"A","asr":asr}), recognize_test).await;
            let job = response_json(response).await;
            let done = st.jobs.wait(job["job_id"].as_str().unwrap(), 5).await.unwrap();
            assert_eq!(done["kind"], "voice_transcript");
            assert_eq!(done["result"], json!({"name":"A","transcript":"new","revision":lib::voice_revision(dir,"A").unwrap(),
                "asr":{"id":id,"label":"actual","language":lang}}));
            assert!(lib::read_card(dir,"A").unwrap().transcript_auto);
            assert_eq!(lib::read_words(dir,"A").unwrap()[0].word, "new");
        }
        assert!(!dir.join("tools").exists());
    }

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
    async fn sample_refuses_hard_links_to_another_recording() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("voices");
        let outside = tmp.path().join("outside.wav");
        std::fs::write(&outside, wavio::encode_wav(&[0.1; 64], 16000, 1)).unwrap();
        std::fs::create_dir_all(dir.join(".originals")).unwrap();
        for file in ["A.wav", ".originals/A.wav"] {
            std::fs::hard_link(&outside, dir.join(file)).unwrap();
        }
        for query in ["name=A", "name=A&original=1", "name=A&profile=1", "name=A&original=1&profile=1"] {
            assert_eq!(recording(&dir, query, None).await.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn preview_body_never_reads_an_equal_length_overwrite_after_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("A.wav");
        let before = wavio::encode_wav(&[0.2; 800], 8000, 1);
        let after = wavio::encode_wav(&[-0.2; 800], 8000, 1);
        assert_eq!(before.len(), after.len());
        std::fs::write(&path, &before).unwrap();
        let query = format!("name=A&rev={}", lib::audio_revision(&path).unwrap());
        let response = recording(tmp.path(), &query, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        std::fs::write(&path, after).unwrap();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(body.as_ref() == before);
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
            name: "A".into(), rev: Some(rev.clone()), original: None, profile: None, expected_revision: None,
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
    async fn profile_rechecks_only_the_requested_audio_during_extraction() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let selected = selected(&p, "current");
        let revision = selected["audio_revision"].as_str().unwrap();
        let current = dir.join("A.wav");
        let original = dir.join(".originals/A.wav");
        std::fs::create_dir(dir.join(".originals")).unwrap();
        wavio::write_mono_f32(&original, &[0.5; 800], 16000).unwrap();

        let root = dir.to_owned();
        let query = format!("name=A&profile=1&rev={revision}");
        let response = request_sample(dir, &query, None, move |src, dst, start, end, rate| {
            let _guard = lib::lock(&root, "A")?;
            std::fs::remove_file(root.join("A.words.json")).unwrap();
            lib::write_transcript(&root, "A", "edited during playback")?;
            lib::write_card(&root, "A", &lib::VoiceCard::default())?;
            copy_window(src, dst, start, end, rate)
        }).await;
        assert_eq!(response.status(), StatusCode::OK);
        let expected = wavio::encode_wav(&wavio::read_mono_f32(&current).unwrap().0, 16000, 1);
        assert_eq!(to_bytes(response.into_body(), expected.len()).await.unwrap(), expected);

        let revision = lib::audio_revision(&original).unwrap();
        let query = format!("name=A&original=1&profile=1&rev={revision}");
        let root = dir.to_owned();
        let response = request_sample(dir, &query, None, move |src, dst, start, end, rate| {
            let _guard = lib::lock(&root, "A")?;
            wavio::write_mono_f32(&current, &vec![-0.25; 48_000], 16000)?;
            copy_window(src, dst, start, end, rate)
        }).await;
        assert_eq!(response.status(), StatusCode::OK);
        let expected = wavio::encode_wav(&[0.5; 800], 16000, 1);
        assert_eq!(to_bytes(response.into_body(), expected.len()).await.unwrap(), expected);
        assert_eq!(lib::audio_revision(&original).unwrap(), revision);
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
    async fn manual_trim_checks_the_open_voice_before_cut_and_at_publication() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let revision = lib::voice_revision(dir, "A").unwrap();
        let body = json!({"name":"A","start":0.1,"end":2.5,"expected_voice_revision":revision});
        let reject = |request: &Value| apply_selected(&p, request, None, convert_wav,
            |_, _, _, _| panic!("cut rejected input"), |_| panic!("published rejected input"));
        for invalid in [json!(null), json!(1), json!(""), json!("a".repeat(63)), json!("g".repeat(64))] {
            let mut request = body.clone();
            request["expected_voice_revision"] = invalid;
            assert_eq!(reject(&request).status(), StatusCode::BAD_REQUEST);
        }
        let mut mixed = body.clone();
        mixed["source"] = json!("current");
        mixed["expected_revision"] = selected(&p, "current")["revision"].clone();
        assert_eq!(reject(&mixed).status(), StatusCode::BAD_REQUEST);
        let mut stale = body.clone();
        stale["expected_voice_revision"] = json!("0".repeat(64));
        assert_changed(reject(&stale)).await;
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), revision);
        let mut replacement = None;
        let response = apply_selected(&p, &body, None, convert_wav, |src, dst, start, end| {
            cut_wav(src, dst, start, end)?;
            lib::write_transcript(dir, "A", "new manual text")?;
            replacement = Some(lib::voice_revision(dir, "A")?);
            Ok(())
        }, |_| panic!("published over an edit"));
        assert_changed(response).await;
        let mut reopened = body.clone();
        reopened["expected_voice_revision"] = json!(replacement.unwrap());
        assert_eq!(reopened["expected_voice_revision"], lib::voice_revision(dir, "A").unwrap());
        crate::audio::wavio::write_mono_f32(&dir.join("A.wav"), &vec![0.4; 48_000], 16_000).unwrap();
        let latest = lib::voice_revision(dir, "A").unwrap();
        assert_changed(reject(&reopened)).await;
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), latest);
        assert!(!dir.join(".originals").exists());

        let mut fresh = body.clone();
        fresh["expected_voice_revision"] = json!(latest);
        let mut events = Vec::new();
        let saved = apply_selected(&p, &fresh, None, convert_wav, cut_wav, |event| {
            events.push(event);
            true
        });
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(response_json(saved).await["voice"], lib::versioned(dir, "A").unwrap());
        assert_eq!(events, vec![json!({"changed":"voices"})]);
        assert_eq!(lib::voice_revision(&dir.join(".originals"), "A").unwrap(), latest);
        let committed = lib::voice_revision(dir, "A").unwrap();
        assert_changed(reject(&fresh)).await;
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), committed);
        assert_eq!(lib::voice_revision(&dir.join(".originals"), "A").unwrap(), latest);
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
    fn protected_cuts_revalidate_sidecar_ownership_even_when_the_revision_is_unchanged() {
        for mode in ["synchronous", "timed", "untimed"] {
            for source in ["current", "original"] {
                for variant in [false, true] {
                    let (tmp, p) = fixture();
                    let dir = tmp.path();
                    let originals = dir.join(".originals");
                    std::fs::create_dir(&originals).unwrap();
                    for ext in ["wav", "words.json", "json", "txt"] {
                        let file = format!("A.{ext}");
                        std::fs::copy(dir.join(&file), originals.join(&file)).unwrap();
                    }
                    let from = if source == "original" { originals.as_path() } else { dir };
                    if mode == "untimed" {
                        std::fs::remove_file(from.join("A.words.json")).unwrap();
                    }
                    let (found, selection) = if mode == "synchronous" {
                        (selected(&p, source), None)
                    } else {
                        let pinned = ref_selection::Versions::capture(dir, "A", source).unwrap();
                        let (result, plan) = ref_selection::analyze(&p, "A", source, pinned, None, convert_wav,
                            |repo, models, audio, _, name, requested| recognize_test(repo, models, audio, "ru", name, requested)
                        ).unwrap();
                        assert_eq!(result.get("asr").is_some(), mode == "untimed");
                        (result, Some((std::sync::Arc::new(plan), 0)))
                    };
                    let candidate = &found["candidates"][0];
                    let mut body = json!({"name":"A","start":candidate["start"],"end":candidate["end"],
                        "source":source,"expected_revision":found["revision"]});
                    if variant {
                        body["keep_as"] = json!("B");
                    }
                    let live = lib::voice_revision(dir, "A").unwrap();
                    let backup = lib::voice_revision(&originals, "A").unwrap();
                    let sibling = from.join("A.words.wav");
                    for during in [false, true] {
                        if !during {
                            std::fs::write(&sibling, b"another voice").unwrap();
                        }
                        let response = apply_selected(&p, &body, selection.clone(), convert_wav, |src, dst, start, end| {
                            assert!(during);
                            cut_wav(src, dst, start, end)?;
                            std::fs::write(&sibling, b"another voice").unwrap();
                            Ok(())
                        }, |_| panic!("notified a rejected cut"));
                        assert_eq!(response.status(), StatusCode::CONFLICT, "{mode} {source} {variant} {during}");
                        assert_eq!(lib::voice_revision(dir, "A").unwrap(), live);
                        assert_eq!(lib::voice_revision(&originals, "A").unwrap(), backup);
                        let (occupied, _) = lib::occupied_names(dir).unwrap();
                        assert_eq!(lib::available_name("B", &occupied), "B");
                        std::fs::remove_file(&sibling).unwrap();
                    }
                    let mut notified = false;
                    let saved = apply_selected(&p, &body, selection, convert_wav, cut_wav, |event| {
                        assert_eq!(event, json!({"changed":"voices"}));
                        notified = true;
                        true
                    });
                    assert_eq!(saved.status(), StatusCode::OK);
                    assert!(notified);
                    assert_eq!(lib::voice_revision(&originals, "A").unwrap(), backup);
                    assert_eq!(lib::voice_revision(dir, "A").unwrap() == live, variant);
                    assert_eq!(lib::audio_path(dir, "B").is_some(), variant);
                }
            }
        }
    }

    #[test]
    fn an_unverifiable_saved_selection_is_a_conflict_before_and_during_the_cut() {
        for source in ["current", "original"] {
            for during in [false, true] {
                let (tmp, p) = fixture();
                let dir = tmp.path();
                let original = dir.join(".originals");
                std::fs::create_dir(&original).unwrap();
                for ext in ["wav", "words.json", "json", "txt"] {
                    let file = format!("A.{ext}");
                    std::fs::copy(dir.join(&file), original.join(&file)).unwrap();
                }
                let found = selected(&p, source);
                let body = json!({"name":"A", "start":0.25, "end":2.25, "source":source,
                    "expected_revision":found["revision"]});
                let extra = if source == "current" { dir.join("A.mp3") } else { original.join("A.mp3") };
                let before = lib::voice_revision(dir, "A").unwrap();
                if !during {
                    std::fs::write(&extra, b"conflict").unwrap();
                }
                let response = apply_reference(&p, &body, convert_wav, |src, dst, start, end| {
                    assert!(during);
                    cut_wav(src, dst, start, end)?;
                    std::fs::write(&extra, b"conflict").unwrap();
                    Ok(())
                }, |_| panic!("false event"));
                assert_eq!(response.status(), StatusCode::CONFLICT);
                std::fs::remove_file(extra).unwrap();
                assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
            }
        }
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
        for name in ["A", "B", lib::ARCHIVE_LOCK] {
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
        std::fs::write(dir.join(".work/B.pending"), b"1").unwrap();
        let reserved = apply_reference(&p, &body, convert_wav, cut_wav, |_| panic!("published a reserved name"));
        assert_eq!(reserved.status(), StatusCode::CONFLICT);
        assert_eq!(lib::versioned(dir, "A").unwrap(), before);
        assert!(lib::audio_path(dir, "B").is_none());
        std::fs::remove_file(dir.join(".work/B.pending")).unwrap();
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
    async fn queue_and_manual_edits_never_pin_a_partly_removed_bundle() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let state = test_state(&p);
        let before = lib::voice_revision(dir, "A").unwrap();
        let guard = lib::lock(dir, "A").unwrap();
        std::fs::rename(dir.join("A.wav"), dir.join("previous.wav")).unwrap();
        let body = json!({"name":"A","text":"manual","card":{"favorite":true}});
        for edit in [Edit::Transcript, Edit::Card] {
            assert_changed(edit_voice(dir, &body, edit, |_| panic!("uncommitted change"))).await;
        }
        assert_changed(submit_transcription(&state, &body, recognize_test).await).await;
        std::fs::rename(dir.join("previous.wav"), dir.join("A.wav")).unwrap();
        drop(guard);
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
    }

    #[tokio::test]
    async fn manual_edit_response_precedes_an_edit_triggered_by_its_event() {
        let (tmp, _) = fixture();
        let dir = tmp.path();
        let body = json!({"name":"A","text":"manual"});
        let mut committed = None;
        let response = edit_voice(dir, &body, Edit::Transcript, |event| {
            assert_eq!(event, json!({"changed":"voices"}));
            let saved = lib::listed_version(dir, "A").unwrap();
            lib::commit_transcript(dir, "A", saved["revision"].as_str().unwrap(), "another edit", None, false).unwrap();
            committed = Some(saved);
            true
        });
        assert_eq!(response.status(), StatusCode::OK);
        let result = response_json(response).await;
        assert_eq!(result["voice"], committed.unwrap());
        assert_eq!(result["voice"]["transcript"], "manual");
        assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("another edit"));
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
    fn reuse_requires_the_same_extension_and_every_sidecar_at_commit() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let dir = dst.path();
        for folder in [src.path(), dir] {
            std::fs::write(folder.join("A.wav"), b"audio").unwrap();
            std::fs::write(folder.join("A.txt"), b"text").unwrap();
            std::fs::write(folder.join("A.jpg"), b"photo").unwrap();
        }
        let zip = export_zip(src.path(), &["A".into()]).unwrap();
        let prepare = || prepare_voice_archive(dir, std::io::Cursor::new(&zip)).unwrap();
        std::fs::rename(dir.join("A.wav"), dir.join("A.flac")).unwrap();
        assert!(prepare().same.is_empty());
        std::fs::rename(dir.join("A.flac"), dir.join("A.wav")).unwrap();
        std::fs::write(dir.join("A.txt"), b"text ").unwrap();
        assert!(prepare().same.is_empty());
        std::fs::write(dir.join("A.txt"), b"text").unwrap();
        for file in ["A.jpg", "A.flac", ".work/A.words.pending"] {
            let plan = prepare();
            assert_eq!(plan.same, ["A"]);
            std::fs::create_dir_all(dir.join(".work")).unwrap();
            std::fs::write(dir.join(file), b"other").unwrap();
            let result: Result<(), String> = commit_voice_archive(dir, plan, |_, _| panic!("stale reuse"));
            assert!(result.is_err());
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"other");
            std::fs::remove_file(dir.join(file)).unwrap();
            std::fs::write(dir.join("A.jpg"), b"photo").unwrap();
        }
        assert_eq!(import_zip(dir, &zip).unwrap().1, ["A"]);
    }

    #[test]
    fn removed_external_parent_aborts_the_variant_and_allows_retry() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let dir = dst.path();
        for folder in [src.path(), dir] {
            std::fs::write(folder.join("P.wav"), b"parent").unwrap();
        }
        std::fs::write(src.path().join("V.wav"), b"variant").unwrap();
        lib::write_card(src.path(), "V", &lib::VoiceCard {
            variant_of: "P".into(), variant: "soft".into(), ..Default::default()
        }).unwrap();
        // Legacy archives could refer to a parent supplied only by the destination.
        let mut legacy = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for file in ["V.wav", "V.json"] {
            legacy.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            legacy.write_all(&std::fs::read(src.path().join(file)).unwrap()).unwrap();
        }
        let zip = legacy.finish().unwrap().into_inner();
        let plan = prepare_voice_archive(dir, std::io::Cursor::new(&zip)).unwrap();
        std::fs::write(dir.join("P.jpg"), b"foreign").unwrap();
        let result: Result<(), String> = commit_voice_archive(dir, plan, |_, _| panic!("changed parent"));
        assert!(result.is_err());
        assert!(!dir.join("V.wav").exists() && !dir.join("V.json").exists());
        assert_eq!(std::fs::read(dir.join("P.jpg")).unwrap(), b"foreign");
        std::fs::remove_file(dir.join("P.jpg")).unwrap();
        let plan = prepare_voice_archive(dir, std::io::Cursor::new(&zip)).unwrap();
        std::fs::remove_file(dir.join("P.wav")).unwrap();
        let result: Result<(), String> = commit_voice_archive(dir, plan, |_, _| panic!("orphan published"));
        assert!(result.is_err());
        assert!(!dir.join("V.wav").exists() && !dir.join("V.json").exists());
        assert!(import_zip(dir, &zip).is_err());
        std::fs::write(dir.join("P.wav"), b"parent").unwrap();
        assert_eq!(import_zip(dir, &zip).unwrap().0, ["V"]);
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
        let result = with_export_read(dir, || {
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
            assert!(matches!(options_snapshot(dir, "A"), Err(e) if e == lib::CHANGED));
            assert!(matches!(ref_selection::Versions::capture(dir, "A", "auto"), Err(e) if e == lib::CHANGED));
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
    fn variant_export_is_self_contained_and_failed_writes_keep_the_previous_zip() {
        use std::fs;
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let exports = tempfile::tempdir().unwrap();
        let target = exports.path().join("voices.zip");
        let files: &[(&str, &[u8])] = &[
            ("Base.wav", b"parent"), ("Soft.wav", b"child"), ("Soft.txt", b"one"),
            ("Soft.words.json", br#"[{"word":"one","start":0,"end":1}]"#),
            ("Soft.json", br#"{"variant_of":"Base","variant":"soft"}"#),
        ];
        for &(name, bytes) in files {
            fs::write(src.path().join(name), bytes).unwrap();
        }
        let names = ["Soft".to_owned()];
        let size = export_zip_to(src.path(), &names, &target).unwrap();
        let bytes = fs::read(&target).unwrap();
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(import_zip(dst.path(), &bytes).unwrap().0, ["Base", "Soft"]);
        assert_eq!(lib::get(dst.path(), "Soft").unwrap().card.variant_of, "Base");
        for &(name, data) in files {
            assert_eq!(fs::read(dst.path().join(name)).unwrap(), data);
        }
        assert_eq!(import_zip(dst.path(), &export_zip(src.path(), &names).unwrap()).unwrap().1, ["Base", "Soft"]);
        crate::voices::checked_zip::inject_failure("voice-export-write");
        assert!(export_zip_to(src.path(), &names, &target).unwrap_err().contains("voice-export-write"));
        assert!(export_zip_to(src.path(), &["Soft".into(), "SOFT".into()], &target).is_err());
        assert!(export_zip_to(src.path(), &[], &target).is_err());
        fs::write(src.path().join("Soft.mp3"), b"extra").unwrap();
        assert!(export_zip_to(src.path(), &names, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert_eq!(fs::read_dir(exports.path()).unwrap().count(), 1);
        fs::remove_file(src.path().join("Soft.mp3")).unwrap();
        export_zip_to(src.path(), &names, &target).unwrap();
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

pub async fn ref_select(State(st): State<ReferenceState>, Json(body): Json<Value>) -> Response {
    submit_selection(&st, &body, ref_selection::convert, recognition::transcribe_reference).await
}

async fn submit_selection(
    st: &ReferenceState, body: &Value, convert: ref_selection::Convert, recognize: voice_jobs::ReferenceAsr,
) -> Response {
    let Ok(name) = exact_name(body, "name") else { return bad(t!("voice-ref-invalid")) };
    let source = match body["source"].as_str() {
        Some(s @ ("current" | "original" | "auto")) => s.to_string(),
        _ => return bad(t!("voice-ref-invalid")),
    };
    let request = match recognition::parse_reference_asr(body.get("asr")) {
        Ok(id) => body.get("asr").map(|_| id),
        Err(e) => return bad(e),
    };
    let p = st.paths.clone();
    if let Err(response) = require_audio(&p.voices_dir, &name) {
        return response;
    }
    let prepared = tokio::task::spawn_blocking(move || {
        let versions = ref_selection::Versions::capture(&p.voices_dir, &name, &source)?;
        Ok::<_, String>((p, name, source, versions))
    }).await;
    let (p, name, source, versions) = match joined(prepared) {
        Ok(Ok(inputs)) => inputs,
        Ok(Err(error)) => return bad(error),
        Err(r) => return r,
    };
    let job = st.jobs.enqueue_voice_selection(name.clone(), move |progress| {
        progress(json!({"type":"progress","stage":"analyze","pct":0}));
        ref_selection::analyze(&p, &name, &source, versions, request.as_ref().map(|id| id.as_deref()), convert, recognize)
    }).await;
    match job {
        Ok(job_id) if crate::app::current_actor() == "agent" => Json(json!({
            "job_id":job_id,
            "handoff":{
                "preview_only":true,
                "wait":"studio_wait",
                "saved_timings":"voice_ref_candidates",
                "recognised":"voice_editor",
                "review":["name","source","asr","candidates"]
            }
        })).into_response(),
        Ok(job_id) => Json(json!({"job_id":job_id})).into_response(),
        Err(error) => crate::app::enqueue_error(error),
    }
}

pub async fn ref_apply(State(st): State<ReferenceState>, Json(body): Json<Value>) -> Response {
    apply_request(&st, body, ref_selection::convert, crate::audio::media::trim_ref).await
}

async fn apply_request(
    st: &ReferenceState, body: Value, convert: ref_selection::Convert,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String> + Send + 'static,
) -> Response {
    let invalid = || bad(t!("voice-ref-invalid"));
    let p = st.paths.clone();
    let selected = match (body.get("job_id"), body.get("index")) {
        (None, None) => None,
        (Some(Value::String(id)), Some(raw)) if !id.trim().is_empty() => {
            let Ok(name) = exact_name(&body, "name") else { return invalid() };
            let Some(index) = raw.as_u64().and_then(|i| usize::try_from(i).ok()) else { return invalid() };
            if !matches!(body["source"].as_str(), Some("current" | "original"))
                || !body["expected_revision"].as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                || !matches!((body["start"].as_f64(), body["end"].as_f64()), (Some(a), Some(b)) if a >= 0.0 && a < b && b.is_finite()) {
                return invalid();
            }
            let Some(snapshot) = st.jobs.snapshot(id).await else { return bad(lib::CHANGED) };
            let result = &snapshot["result"];
            if snapshot["status"] != "done" || snapshot["kind"] != "analyze" || result["name"] != name
                || result["source"] != body["source"] || result["revision"] != body["expected_revision"]
                || result["candidates"].get(index).is_none() {
                return bad(lib::CHANGED);
            }
            let Some(plan) = st.jobs.voice_selection(id, &name).await else { return bad(lib::CHANGED) };
            Some((plan, index))
        }
        _ => return invalid(),
    };
    joined(tokio::task::spawn_blocking(move || {
        apply_selected(&p, &body, selected, convert, cut, crate::app::publish)
    }).await).unwrap_or_else(|response| response)
}

#[cfg(test)]
fn apply_reference(
    p: &VoicePaths, body: &Value, convert: ref_selection::Convert,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
    publish: impl FnOnce(Value) -> bool,
) -> Response {
    apply_selected(p, body, None, convert, cut, publish)
}

fn apply_selected(
    p: &VoicePaths, body: &Value, selected: Option<(std::sync::Arc<ref_selection::SelectionPlan>, usize)>,
    convert: ref_selection::Convert, cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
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
    let manual = selected.is_none() && ["source", "expected_revision", "keep_as", "job_id", "index"]
        .iter().all(|key| body.get(*key).is_none());
    let result = if manual {
        match body.get("expected_voice_revision") {
            None => lib::trim(&p.voices_dir, &name, start, end, cut),
            Some(Value::String(s)) if s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) => {
                lib::trim_expected(&p.voices_dir, &name, start, end, Some(&s.to_ascii_lowercase()), cut)
            }
            _ => return invalid(),
        }
    } else {
        if body.get("expected_voice_revision").is_some() {
            return invalid();
        }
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
        match selected {
            Some((plan, index)) => plan.apply(p, &name, choice, index, cut),
            None => ref_selection::apply(p, &name, choice, convert, cut),
        }.map_err(|error| {
            // A failed cut or destination error is not a conflict unless the
            // pinned source also changed or can no longer be validated.
            if error == lib::CHANGED {
                return error;
            }
            match ref_selection::Versions::capture(&p.voices_dir, &name, source)
                .and_then(|versions| versions.revision(&name, source))
            {
                Ok(actual) if actual == expected => error,
                _ => lib::CHANGED.to_owned(),
            }
        })
    };
    match result {
        Ok(v) => {
            publish(json!({ "changed": "voices" }));
            Json(json!({ "voice": v })).into_response()
        }
        Err(e) => bad(e),
    }
}
