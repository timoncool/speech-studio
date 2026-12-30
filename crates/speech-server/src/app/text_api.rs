//! Маршруты подготовки текста: глобальный словарь произношения, импорт словарей Balabolka, предпросмотр подготовки
//! блока с трассировкой слоёв, счётчики срабатываний словаря и слова проекта, которых нет ни в одном словаре.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use axum::extract::{Multipart, Path as AxPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::app::{context, revisions};
use crate::text::pron_dict;
use crate::text::pron_dict::Entry;
use crate::speech::{self, PrepareText, SpeechPaths};
use crate::AppState;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/text/prepare", post(prepare))
        .route("/text/drama-ipa/preview", post(drama_preview)
            .route_layer(axum::middleware::from_fn(super::acting_settings::author_only)))
        .route("/text/spell-numerals", post(spell_numerals))
        .route("/dictionary", get(get_global).put(put_global))
        .route("/dictionary/import", post(import))
        .route("/projects/{pid}/dictionary-counts", get(counts))
        .route("/projects/{pid}/dictionary", get(get_project_dictionary).put(put_project_dictionary))
        .route("/projects/{pid}/unknown-words", get(unknown_words))
}

fn refuse(status: StatusCode, code: &str, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "error": code, "detail": detail.into() }))).into_response()
}

fn joined<T>(r: Result<T, tokio::task::JoinError>) -> Result<T, Response> {
    r.map_err(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))
}

fn paths(st: &AppState) -> SpeechPaths {
    SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    }
}

/// Ответ словаря: записи сверху вниз.
#[derive(Serialize)]
struct EntriesResponse {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntriesBody {
    entries: Vec<Entry>,
}

pub(super) const DICTIONARY_REV_HEADER: &str = "x-dictionary-rev";
const PAGE_BYTES: usize = 40_000;

struct Paging {
    from: usize,
    limit: usize,
    offset: usize,
}

fn invalid_page(detail: &str) -> Response {
    refuse(StatusCode::BAD_REQUEST, "bad_request", detail)
}

fn paging(query: &str, has_revision: bool) -> Result<Option<Paging>, Response> {
    let (mut from, mut limit, mut offset) = (None, None, None);
    for field in query.split('&') {
        let (key, value) = field.split_once('=').unwrap_or((field, ""));
        let slot = match percent_decode_str(key).decode_utf8_lossy().as_ref() {
            "from" => &mut from,
            "limit" => &mut limit,
            "offset" => &mut offset,
            _ => continue,
        };
        let number = revisions::parse_revision(&percent_decode_str(value).collect::<Vec<_>>())
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| invalid_page("from, limit and offset must be nonnegative safe integers"))?;
        if slot.replace(number).is_some() {
            return Err(invalid_page("repeated paging parameter"));
        }
    }
    if from.is_none() && limit.is_none() && offset.is_none() {
        return Ok(None);
    }
    if limit == Some(0) {
        return Err(invalid_page("limit must be positive"));
    }
    let offset = offset.unwrap_or(0);
    if offset != 0 && !has_revision {
        return Err(invalid_page("a nonzero offset requires a revision"));
    }
    Ok(Some(Paging { from: from.unwrap_or(0), limit: limit.unwrap_or(usize::MAX), offset }))
}

#[derive(Serialize)]
struct Page<'a> {
    entries: &'a [Entry],
    total: usize,
    next: usize,
    more: bool,
    rev: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunk: Option<Chunk>,
}

#[derive(Serialize)]
struct Chunk {
    index: usize,
    offset: usize,
    next_offset: Option<usize>,
    total_bytes: usize,
    data_base64: String,
}

fn dictionary_error(detail: impl ToString) -> Response {
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed", detail.to_string())
}

fn dictionary_page(entries: &[Entry], paging: Paging, rev: serde_json::Value) -> Result<Response, Response> {
    let total = entries.len();
    let Paging { from, limit, offset } = paging;
    let start = from.min(total);
    let mut page = Page { entries: &[], total, next: total, more: false, rev, chunk: None };
    // next=total и more=false дают верхнюю границу размера метаданных.
    let mut size = serde_json::to_vec_pretty(&page).map_err(dictionary_error)?.len();
    let mut end = start;
    for entry in entries[start..].iter().take(limit) {
        let pretty = serde_json::to_vec_pretty(entry).map_err(dictionary_error)?;
        // Внутри entries каждая строка глубже на четыре пробела; первая запись добавляет ещё "\n" и "\n  ".
        let lines = 1 + pretty.iter().filter(|&&byte| byte == b'\n').count();
        size += pretty.len() + 4 * lines + if end == start { 4 } else { 2 };
        if size > PAGE_BYTES {
            if end != start {
                break;
            }
            let bytes = serde_json::to_vec(entry).map_err(dictionary_error)?;
            if offset >= bytes.len() {
                return Err(invalid_page("offset is outside the entry"));
            }
            page.chunk = Some(Chunk {
                index: start, offset, next_offset: Some(bytes.len()), total_bytes: bytes.len(), data_base64: String::new(),
            });
            let overhead = serde_json::to_vec_pretty(&page).map_err(dictionary_error)?.len();
            let stop = bytes.len().min(offset + (PAGE_BYTES - overhead) / 4 * 3);
            let chunk = page.chunk.as_mut().expect("chunk metadata");
            chunk.data_base64 = STANDARD.encode(&bytes[offset..stop]);
            chunk.next_offset = (stop < bytes.len()).then_some(stop);
            page.next = if chunk.next_offset.is_some() { start } else { start + 1 };
            page.more = page.next < total;
            return Ok(Json(page).into_response());
        }
        end += 1;
    }
    if offset != 0 {
        return Err(invalid_page("offset applies only to an oversized entry"));
    }
    page.entries = &entries[start..end];
    page.next = end;
    page.more = end < total;
    Ok(Json(page).into_response())
}

/// GET /projects/{pid}/dictionary — записи словаря проекта сверху вниз. Проект приходит окну без словаря, и он
/// спрашивает его отдельно, когда окно словаря открыто: словарь бывает в сотню тысяч записей.
async fn get_project_dictionary(
    State(st): State<AppState>, AxPath(pid): AxPath<String>, RawQuery(query): RawQuery,
) -> Result<Response, Response> {
    let page = paging(query.as_deref().unwrap_or(""), context::save_origin().expected.is_some())?;
    let ws = st.workspace;
    joined(tokio::task::spawn_blocking(move || {
        project_exists(&ws, &pid)?;
        let entries = speech::load(&ws, &pid).map_err(dictionary_error)?.dictionary;
        let Some(page) = page else {
            return Ok(Json(EntriesResponse { entries }).into_response());
        };
        // track сверяет ревизию до и после обработчика и только тогда выставляет заголовок.
        let rev = revisions::revision_at(&ws.join(pid)).map_err(|detail| {
            if detail.starts_with(revisions::PROJECT_CHANGED) {
                refuse(StatusCode::CONFLICT, revisions::PROJECT_CHANGED, detail)
            } else {
                dictionary_error(detail)
            }
        })?;
        dictionary_page(&entries, page, json!(rev))
    }).await)?
}

/// PUT /projects/{pid}/dictionary — заменить словарь проекта целиком (порядок записей — порядок срабатывания).
async fn put_project_dictionary(
    State(st): State<AppState>, AxPath(pid): AxPath<String>, RawQuery(query): RawQuery, Json(body): Json<EntriesBody>,
) -> Result<Response, Response> {
    if paging(query.as_deref().unwrap_or(""), context::save_origin().expected.is_some())?.is_some() {
        return Err(invalid_page("PUT replaces the entire dictionary"));
    }
    let ws = st.workspace;
    joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        project_exists(&ws, &pid)?;
        check_writable(&ws.join(&pid).join("dictionary.json"))?;
        let entries = body.entries;
        let saved = entries.clone();
        speech::edit(&ws, &pid, |project| project.dictionary = saved)
            .map_err(|error| save_error(&entries, error))?;
        Ok(Json(EntriesResponse { entries }).into_response())
    })).await)?
}

fn check_writable(path: &Path) -> Result<(), Response> {
    // Атомарная замена в доступном каталоге может обойти защиту самого файла от записи.
    match std::fs::metadata(path) {
        Ok(info) if info.permissions().readonly() => Err(dictionary_error(format!("{}: read-only dictionary", path.display()))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(dictionary_error(format!("{}: {e}", path.display()))),
    }
}

fn save_error(entries: &[Entry], error: String) -> Response {
    let error = if context::current_actor() == "agent" { "dictionary".into() } else { error };
    // Оба хранилища уже проверяют правила при записи; повторная компиляция нужна только для разбора ошибки.
    match pron_dict::validate(entries) {
        Err(_) => refuse(StatusCode::BAD_REQUEST, "dict-invalid", error),
        Ok(()) => dictionary_error(error),
    }
}

/// Проект, о котором спрашивает маршрут словаря: id, не называющий проект, — 404 `no_project`, а проект или его
/// отдельный словарь, который не читается, — 500.
fn project_exists(workspace: &Path, pid: &str) -> Result<(), Response> {
    let missing = || refuse(StatusCode::NOT_FOUND, "no_project", t!("speech-no-project", pid = pid.to_string()));
    if !crate::platform::workspace::is_pid(pid) {
        return Err(missing());
    }
    let file = crate::speech::project_path(workspace, pid);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
        Err(e) => return Err(dictionary_error(format!("{}: {e}", file.display()))),
    };
    let project: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| dictionary_error(format!("{}: {e}", file.display())))?;
    if project.get("kind").and_then(serde_json::Value::as_str) != Some(crate::speech::KIND) {
        return Err(missing());
    }
    Ok(())
}

fn global_revision(headers: &HeaderMap, query: &str) -> Result<Option<String>, Response> {
    let invalid = || refuse(
        StatusCode::BAD_REQUEST,
        "invalid_revision",
        "use one x-dictionary-rev header or rev query parameter with 64 lowercase hexadecimal digits",
    );
    let mut expected = None;
    let mut accept = |value: &str| {
        if expected.is_some() || value.len() != 64 || !value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(invalid());
        }
        expected = Some(value.to_owned());
        Ok(())
    };
    for header in headers.get_all(DICTIONARY_REV_HEADER) {
        accept(header.to_str().map_err(|_| invalid())?)?;
    }
    for field in query.split('&') {
        let (key, value) = field.split_once('=').unwrap_or((field, ""));
        if percent_decode_str(key).eq(b"rev".iter().copied()) {
            accept(&percent_decode_str(value).decode_utf8().map_err(|_| invalid())?)?;
        }
    }
    Ok(expected)
}

fn digest(entries: &[Entry]) -> Result<String, Response> {
    use std::fmt::Write;

    let bytes = serde_json::to_vec(entries).map_err(dictionary_error)?;
    let mut revision = String::with_capacity(64);
    for byte in Sha256::digest(bytes).iter() {
        write!(&mut revision, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(revision)
}

fn global_lock(root: &Path) -> Result<Arc<Mutex<()>>, Response> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = LazyLock::new(Mutex::default);
    let key = root.canonicalize().map_err(dictionary_error)?;
    let mut locks = LOCKS.lock().map_err(dictionary_error)?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

fn read_global(root: &Path) -> Result<Vec<Entry>, Response> {
    #[derive(Deserialize)]
    struct DictionaryFile {
        version: u32,
        entries: Vec<Entry>,
    }
    let path = pron_dict::global_path(root);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(dictionary_error(format!("{}: {e}", path.display()))),
    };
    let file: DictionaryFile = serde_json::from_slice(&bytes)
        .map_err(|e| dictionary_error(format!("{}: {e}", path.display())))?;
    if file.version != 1 {
        return Err(dictionary_error(format!("{}: unsupported dictionary version {}", path.display(), file.version)));
    }
    pron_dict::validate(&file.entries).map_err(dictionary_error)?;
    Ok(file.entries)
}

async fn get_global(
    State(st): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery,
) -> Result<Response, Response> {
    global_dictionary(st.repo_root, headers, query, None).await
}

async fn put_global(
    State(st): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery, Json(body): Json<EntriesBody>,
) -> Result<Response, Response> {
    global_dictionary(st.repo_root, headers, query, Some(body.entries)).await
}

impl AppState {
    pub(crate) fn pronunciation_dictionary(&self) -> Result<(String, u64), String> {
        self.with_pronunciation_dictionary(Ok)
    }

    pub(crate) fn with_pronunciation_dictionary<T>(
        &self, publish: impl FnOnce((String, u64)) -> Result<T, String>,
    ) -> Result<T, String> {
        let unavailable = |_| "dictionary_unavailable".to_string();
        let lock = global_lock(&self.repo_root).map_err(unavailable)?;
        let _guard = lock.lock().map_err(|_| "dictionary_unavailable")?;
        let entries = read_global(&self.repo_root).map_err(unavailable)?;
        let revision = digest(&entries).map_err(unavailable)?;
        let epoch = DICTIONARY_EPOCHS.lock().map_err(|_| "dictionary_unavailable")?
            .get(&self.repo_root).copied().unwrap_or(0);
        publish((revision, epoch))
    }
}

static DICTIONARY_EPOCHS: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(Mutex::default);

async fn global_dictionary(
    root: PathBuf, headers: HeaderMap, query: Option<String>, replacement: Option<Vec<Entry>>,
) -> Result<Response, Response> {
    let query = query.as_deref().unwrap_or("");
    let expected = global_revision(&headers, query)?;
    if replacement.is_some() && context::current_actor() == "agent" && expected.is_none() {
        return Err(refuse(StatusCode::BAD_REQUEST, "invalid_revision", "dictionary snapshot"));
    }
    let page = paging(query, expected.is_some())?;
    if replacement.is_some() && page.is_some() {
        return Err(invalid_page("PUT replaces the entire dictionary"));
    }
    joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        let lock = global_lock(&root)?;
        let guard = lock.lock().map_err(dictionary_error)?;
        let current = read_global(&root)?;
        let revision = digest(&current)?;
        if expected.is_some_and(|base| base != revision) {
            return Err(refuse(StatusCode::CONFLICT, "dictionary_changed", "the dictionary changed: read it again"));
        }
        let (entries, revision) = if let Some(entries) = replacement {
            let updated = digest(&entries)?;
            check_writable(&pron_dict::global_path(&root))?;
            let mut epochs = DICTIONARY_EPOCHS.lock().map_err(dictionary_error)?;
            pron_dict::save_global(&root, &entries).map_err(|error| save_error(&entries, error))?;
            if updated != revision {
                *epochs.entry(root).or_default() += 1;
            }
            (entries, updated)
        } else {
            (current, revision)
        };
        drop(guard);
        let response = match page {
            Some(page) => dictionary_page(&entries, page, json!(revision))?,
            None => Json(EntriesResponse { entries }).into_response(),
        };
        Ok(([(DICTIONARY_REV_HEADER, revision)], response).into_response())
    })).await)?
}

/// POST /dictionary/import (multipart `file`) — разобрать словарь Balabolka; записи возвращаются, не сохраняются:
/// куда их положить (глобально или в проект) и в каком месте, решает окно.
async fn import(mut multipart: Multipart) -> Response {
    let mut got: Option<(String, Vec<u8>)> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        let name = field.file_name().unwrap_or("dictionary.dic").to_string();
        match field.bytes().await {
            Ok(b) => got = Some((name, b.to_vec())),
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    }
    let Some((name, bytes)) = got else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file");
    };
    match pron_dict::import_balabolka(&name, &bytes) {
        Ok(entries) => Json(json!({ "entries": entries, "source": name })).into_response(),
        Err(e) => refuse(StatusCode::BAD_REQUEST, "dict-import-unknown", e),
    }
}

#[derive(Deserialize)]
struct PrepareBody {
    text: String,
    #[serde(default)]
    pid: Option<String>,
    #[serde(default)]
    block: Option<String>,
    #[serde(default)]
    lang: Option<String>,
    /// The engine the preparation is shown for: stress and markup do not reach every engine.
    #[serde(default)]
    engine: Option<String>,
}

#[derive(Deserialize)]
struct NumeralBlock {
    text: String,
    lang: String,
    engine: String,
    #[serde(flatten)]
    _extra: HashMap<String, serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct NumeralRequest {
    locale: String,
    blocks: Vec<NumeralBlock>,
    #[serde(flatten)]
    _extra: HashMap<String, serde::de::IgnoredAny>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NumeralResponse {
    pub(super) blocks: Vec<Option<String>>,
}

async fn spell_numerals(
    body: Result<Json<NumeralRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<NumeralResponse>, Response> {
    let Json(body) = body.map_err(|err| refuse(err.status(), "bad_numerals", "Expected locale and blocks with text, lang and engine"))?;
    joined(tokio::task::spawn_blocking(move || {
        let blocks = body.blocks.iter().map(|block| {
            crate::text::numerals::spell(
                &block.text,
                &block.lang,
                &body.locale,
                block.engine == crate::engines::models::DRAMA_TTS,
            )
        }).collect();
        Json(NumeralResponse { blocks })
    }).await)
}

/// POST /text/prepare — что синтез сделает с текстом: итог, шаги по слоям, нераспознанное, что движок проигнорирует.
async fn prepare(State(st): State<AppState>, Json(body): Json<PrepareBody>) -> Response {
    let p = paths(&st);
    let done = joined(
        tokio::task::spawn_blocking(move || {
            speech::prepare_text(
                &p,
                PrepareText {
                    text: body.text,
                    pid: body.pid,
                    block: body.block,
                    lang: body.lang,
                    engine: body.engine,
                },
            )
        })
        .await,
    );
    match done {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "prepare-failed", e),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DramaTarget {
    pid: String,
    bid: String,
}

impl AppState {
    pub fn author_drama_ipa_request(port: u16, pid: &str, bid: &str, revision: u64) -> axum::extract::Request {
        let mut request = super::acting_settings::author_request(port, None);
        *request.method_mut() = axum::http::Method::POST;
        *request.uri_mut() = axum::http::Uri::from_static("/text/drama-ipa/preview");
        request.headers_mut().insert("x-project-rev", revision.into());
        request.headers_mut().insert("content-type", axum::http::HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(json!({"pid":pid,"bid":bid}).to_string());
        request
    }
}

async fn drama_preview(
    State(st): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery, body: axum::body::Bytes,
) -> Response {
    if headers.contains_key("x-speech-agent") || super::current_actor() != "window:main" {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let mut revisions = headers.get_all("x-project-rev").iter();
    let Some(revision) = revisions.next().and_then(|v| revisions::parse_revision(v.as_bytes()))
        .filter(|_| revisions.next().is_none()) else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
    };
    let Ok(target) = serde_json::from_slice::<DramaTarget>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "target");
    };
    if query.is_some() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "query");
    }
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(super::carry(move || {
        speech::drama_ipa::preview(&p, &target.pid, &target.bid, revision)
    })).await) {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(e)) if e == super::PROJECT_CHANGED => refuse(StatusCode::CONFLICT, super::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(response) => response,
    }
}

/// GET /projects/{pid}/dictionary-counts — сколько раз каждая запись (проекта и глобальная) встречается в тексте.
async fn counts(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let done = joined(tokio::task::spawn_blocking(move || speech::dictionary_counts(&p, &pid)).await);
    match done {
        Ok(Ok(counts)) => Json(json!({ "counts": counts })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "project_missing", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/unknown-words — слова проекта, которых нет в словаре ударений и в словаре произношения, и
/// то, что нормализатор не смог прочесть (латиница, цифры): с числом вхождений, частые сверху.
async fn unknown_words(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let done = joined(tokio::task::spawn_blocking(move || speech::unknown_words(&p, &pid)).await);
    match done {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "unknown-words-failed", e),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use axum::body::{to_bytes, Body};
    use serde_json::Value;
    use axum::http::{header, Request};
    use tower::ServiceExt;

    use super::*;

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn request(method: &str, uri: &str, body: Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    const GLOBAL: &str = "/dictionary";
    const PROJECT: &str = "/projects/dictsnapshot/dictionary";
    const ORIGIN: &str = "http://localhost:5173";

    fn isolated_router_test(name: &str) -> bool {
        const CHILD: &str = "SPEECH_TEST_DICTIONARY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        // Сборка настоящего роутера устанавливает общие для процесса tools и журнал.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("app::text_api::tests::{name}"), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;") && stdout.contains(name),
            "{stdout}\n{}", String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    fn dictionary_app(root: &Path) -> Router {
        let state = AppState::new(root);
        speech::save(&state.workspace, "dictsnapshot", &speech::from_text("Book", "Hello", "Reader")).unwrap();
        crate::build_router(state)
    }

    #[tokio::test]
    async fn drama_prepare_matches_private_preview_but_not_an_ordinary_copy() {
        if !isolated_router_test("drama_prepare_matches_private_preview_but_not_an_ordinary_copy") { return; }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let api = crate::build_router(state.clone());
        let post = |uri: &str, body| {
            let mut req = request("POST", uri, body);
            req.headers_mut().insert(header::HOST, "127.0.0.1:8797".parse().unwrap());
            req
        };
        let (status, created) = send(&api, post("/projects", json!({
            "corpus":"ru_drama_ipa","drama_ipa_mode":"ipa"
        }))).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let pid = created["project_id"].as_str().unwrap();
        let rev = super::super::project_revision_at(&state.workspace.join(pid)).unwrap();
        let block = &created["project"]["chapters"][0]["blocks"][3];
        let bid = block["id"].as_str().unwrap();
        let text = block["text"].as_str().unwrap();
        let (status, preview) = send(&api, AppState::author_drama_ipa_request(8797, pid, bid, rev)).await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        let prepare = |text: &str| post("/text/prepare", json!({"pid":pid,"block":bid,"text":text}));
        let (status, result) = send(&api, prepare(text)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["prepared"]["text"], text);
        assert_eq!(result["prepared"]["engine_text"], preview["engine_text"]);
        assert_eq!(result["prepared"]["engine_text"].as_str().unwrap().matches("ˈvʲet͡ɕɪr").count(), 2);
        assert_eq!(send(&api, prepare(&format!("{text} "))).await.0, StatusCode::BAD_REQUEST);
        let plain = post("/text/prepare", json!({"text":text,"engine":"drama3","lang":"ru"}));
        let (status, result) = send(&api, plain).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["prepared"]["engine_text"], text);
        assert!(result.get("drama_ipa").is_none());
    }

    fn large_dictionary() -> Vec<Entry> {
        let mut entries: Vec<_> = (0..=500).map(|i| Entry {
            id: format!("entry{i}"), find: format!("слово{i}"), say: format!("звук{i}"),
            source: "речь.dic".into(), review: "approved".into(), ..Default::default()
        }).collect();
        entries[500].note = "Ж\u{1f600}\"\n\\!".repeat(8192);
        assert_eq!(entries[500].note.len(), 80 * 1024);
        entries
    }

    fn revision_header(path: &str) -> &'static str {
        if path == GLOBAL { "x-dictionary-rev" } else { "x-project-rev" }
    }

    fn window_request(method: &str, uri: &str, body: Value, bases: &[&str]) -> Request<Body> {
        let mut req = request(method, uri, body);
        req.headers_mut().insert(header::HOST, "127.0.0.1:8797".parse().unwrap());
        req.headers_mut().insert(header::ORIGIN, ORIGIN.parse().unwrap());
        req.headers_mut().insert("x-speech-window", "dict-test".parse().unwrap());
        let name = revision_header(req.uri().path());
        for base in bases {
            req.headers_mut().append(name, base.parse().unwrap());
        }
        req
    }

    async fn success(app: &Router, req: Request<Body>) -> (String, Value) {
        let name = revision_header(req.uri().path());
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ORIGIN);
        let exposed = headers[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap();
        for key in ["x-project-rev", "x-dictionary-rev"] {
            assert!(exposed.split(',').any(|s| s.trim().eq_ignore_ascii_case(key)));
            assert_eq!(headers.get_all(key).iter().count(), (key == name) as usize);
        }
        let rev = headers[name].to_str().unwrap().to_owned();
        if name == "x-project-rev" {
            assert!(rev.bytes().all(|b| b.is_ascii_digit()));
            assert!(rev.parse::<u64>().unwrap() <= 9_007_199_254_740_991);
        } else {
            assert_eq!(rev.len(), 64);
            assert!(rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        }
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (rev, serde_json::from_slice(&bytes).unwrap())
    }

    async fn full(app: &Router, path: &str, method: &str, bases: &[&str], entries: &[Entry]) -> String {
        let expected = json!({ "entries": entries });
        let body = if method == "GET" { Value::Null } else { expected.clone() };
        let (rev, received) = success(app, window_request(method, path, body, bases)).await;
        assert_eq!(received, expected);
        if path == GLOBAL {
            let bytes = serde_json::to_string(entries).unwrap();
            let expected_digest = sha2::Sha256::digest(bytes.as_bytes());
            let actual_digest: Vec<u8> = (0..rev.len()).step_by(2)
                .map(|i| u8::from_str_radix(&rev[i..i + 2], 16).unwrap())
                .collect();
            assert_eq!(actual_digest.as_slice(), &expected_digest[..]);
            if entries.is_empty() {
                assert_eq!(rev, "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945");
            }
        }
        rev
    }

    async fn rejected(response: Response, status: StatusCode, code: &str) {
        assert_eq!(response.status(), status);
        assert!(!response.headers().contains_key("x-project-rev"));
        assert!(!response.headers().contains_key("x-dictionary-rev"));
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let error: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(error["error"], code);
        assert!(!error["detail"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn agent_dictionary_requires_one_snapshot_and_never_echoes_private_errors() {
        if !isolated_router_test("agent_dictionary_requires_one_snapshot_and_never_echoes_private_errors") { return; }
        let root = tempfile::tempdir().unwrap();
        let api = dictionary_app(root.path());
        let marker = "private-dictionary-599";
        for path in [GLOBAL, PROJECT] {
            let base = full(&api, path, "GET", &[], &[]).await;
            let put = |uri: &str, bases: &[&str]| {
                let mut req = window_request("PUT", uri, json!({"entries":[{"id":"rule","find":"cat","say":marker}]}), bases);
                req.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
                api.clone().oneshot(req)
            };
            let mut notices = crate::app::events::subscribe();
            for invalid in [
                put(path, &[]).await.unwrap(), put(path, &[&base, &base]).await.unwrap(),
                put(path, &["-1"]).await.unwrap(), put(&format!("{path}?rev={base}"), &[&base]).await.unwrap(),
            ] {
                rejected(invalid, StatusCode::BAD_REQUEST, "invalid_revision").await;
            }
            assert!(notices.is_empty());
            let saved = put(&format!("{path}?rev={base}"), &[]).await.unwrap();
            assert_eq!(saved.status(), StatusCode::OK);
            let revision = saved.headers()[revision_header(path)].to_str().unwrap();
            assert_ne!(revision, base);
            let message = notices.try_recv().unwrap();
            assert!(!message.contains(marker));
            assert_eq!(serde_json::from_str::<Value>(&message).unwrap()["by"], "agent");
            assert_eq!(put(path, &[&base]).await.unwrap().status(), StatusCode::CONFLICT);
            let file = if path == GLOBAL { pron_dict::global_path(root.path()) }
                else { root.path().join("workspace/dictsnapshot/dictionary.json") };
            let before = std::fs::read(&file).unwrap();
            let mut permissions = std::fs::metadata(&file).unwrap().permissions();
            let original = permissions.clone();
            permissions.set_readonly(true);
            std::fs::set_permissions(&file, permissions).unwrap();
            let failure = put(path, &[revision]).await.unwrap();
            std::fs::set_permissions(&file, original).unwrap();
            assert!(failure.status().is_server_error());
            let bytes = to_bytes(failure.into_body(), usize::MAX).await.unwrap();
            let error = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(!error.contains(marker) && !error.contains("dictionary.json"));
            assert_eq!(std::fs::read(file).unwrap(), before);
            assert!(notices.is_empty());
        }
    }

    #[tokio::test]
    async fn dictionary_save_notifies_both_tabs_once_without_rules() {
        if !isolated_router_test("dictionary_save_notifies_both_tabs_once_without_rules") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let app = dictionary_app(root.path());
        let mut pages = [crate::app::events::subscribe(), crate::app::events::subscribe()];
        let entries = [Entry { id:"rule".into(), find:"closed-word".into(), say:"closed-reading".into(),
            note:"closed-note".into(), ..Default::default() }];
        for path in [GLOBAL, PROJECT] {
            let base = full(&app, path, "GET", &[], &[]).await;
            let rev = full(&app, path, "PUT", &[&base], &entries).await;
            let stale = window_request("PUT", path, json!({"entries":[]}), &[&base]);
            assert_eq!(app.clone().oneshot(stale).await.unwrap().status(), StatusCode::CONFLICT);
            let expected = if path == GLOBAL {
                json!({"changed":"dictionary","rev":rev,"by":"window:dict-test"})
            } else {
                json!({"changed":"project","pid":"dictsnapshot","rev":rev.parse::<u64>().unwrap(),"by":"window:dict-test","job":false})
            };
            for page in &mut pages {
                assert_eq!(serde_json::from_str::<Value>(&page.try_recv().unwrap()).unwrap(), expected);
                assert!(page.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn full_window_dictionary_round_trips_and_rejects_ambiguous_or_stale_bases() {
        if !isolated_router_test("full_window_dictionary_round_trips_and_rejects_ambiguous_or_stale_bases") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let app = dictionary_app(root.path());
        let entries = large_dictionary();
        for path in [GLOBAL, PROJECT] {
            let empty = full(&app, path, "GET", &[], &[]).await;
            let saved = full(&app, path, "PUT", &[&empty], &entries).await;
            assert_ne!(saved, empty);
            let current = full(&app, path, "GET", &[], &entries).await;
            assert_eq!(saved, current);
            let mut notices = crate::app::events::subscribe();
            let changed = if path == GLOBAL { "dictionary_changed" } else { "project_changed" };
            let invalid = if path == GLOBAL {
                ["a".repeat(63), "A".repeat(64), "0".repeat(65)]
            } else {
                ["9007199254740992".into(), "1.5".into(), "-1".into()]
            };
            for method in ["GET", "PUT"] {
                let call = |uri: &str, bases: &[&str]| app.clone().oneshot(window_request(method, uri, json!({"entries":[]}), bases));
                rejected(call(path, &[&empty]).await.unwrap(), StatusCode::CONFLICT, changed).await;
                for bad in &invalid {
                    rejected(call(path, &[bad]).await.unwrap(), StatusCode::BAD_REQUEST, "invalid_revision").await;
                    rejected(call(&format!("{path}?rev={bad}"), &[]).await.unwrap(), StatusCode::BAD_REQUEST, "invalid_revision").await;
                }
                for result in [
                    call(path, &[&current, &current]).await,
                    call(&format!("{path}?rev={current}"), &[&current]).await,
                    call(&format!("{path}?rev={current}&r%65v={current}"), &[]).await,
                ] {
                    rejected(result.unwrap(), StatusCode::BAD_REQUEST, "invalid_revision").await;
                }
            }
            assert_eq!(full(&app, path, "GET", &[], &entries).await, current);
            assert!(matches!(notices.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty)));
            let cleared = full(&app, path, "PUT", &[&current], &[]).await;
            assert_ne!(cleared, current);
            assert_eq!(cleared, full(&app, path, "GET", &[], &[]).await);
            let mut agent = window_request("GET", path, Value::Null, &[]);
            agent.headers_mut().insert(header::ORIGIN, "https://foreign.example".parse().unwrap());
            let response = app.clone().oneshot(agent).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
    }

    async fn page(app: &Router, path: &str, query: &str, expected: &str) -> Value {
        let req = window_request("GET", &format!("{path}?{query}"), Value::Null, &[]);
        let (header, page) = success(app, req).await;
        assert_eq!(header, expected);
        if path == GLOBAL {
            assert_eq!(page["rev"], header);
        } else {
            assert_eq!(page["rev"], header.parse::<u64>().unwrap());
        }
        let size = serde_json::to_vec_pretty(&page).unwrap().len();
        assert!(size <= 40_000, "{query}: {size} bytes");
        page
    }

    #[tokio::test]
    async fn both_dictionary_pages_reassemble_oversized_rules_and_validate_cursors() {
        if !isolated_router_test("both_dictionary_pages_reassemble_oversized_rules_and_validate_cursors") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let app = dictionary_app(root.path());
        let mut entries = large_dictionary();
        entries.push(Entry { id: "last".into(), find: "end".into(), ..Default::default() });
        let compact = serde_json::to_vec(&entries[500]).unwrap();
        for path in [GLOBAL, PROJECT] {
            let empty = full(&app, path, "GET", &[], &[]).await;
            let first = page(&app, path, "offset=0", &empty).await;
            assert_eq!(first["entries"], json!([]));
            assert_eq!(first["total"], 0);
            assert_eq!(first["next"], 0);
            assert_eq!(first["more"], false);
            let saved = full(&app, path, "PUT", &[], &entries).await;
            let rev = full(&app, path, "GET", &[], &entries).await;
            assert_eq!(saved, rev);
            let one = page(&app, path, "limit=1", &rev).await;
            assert_eq!(one["entries"], json!([entries[0]]));
            assert_eq!(one["next"], 1);
            for from in [502, 9_007_199_254_740_991u64] {
                let end = page(&app, path, &format!("from={from}"), &rev).await;
                assert_eq!(end["entries"], json!([]));
                assert_eq!(end["next"], 502);
                assert_eq!(end["more"], false);
            }
            let mut rebuilt = Vec::<Entry>::new();
            let mut bytes = Vec::new();
            let mut chunks = 0;
            let mut query = "from=0&limit=9007199254740991".to_string();
            loop {
                let part = page(&app, path, &query, &rev).await;
                assert_eq!(part["total"], entries.len());
                if let Some(chunk) = part.get("chunk") {
                    assert_eq!(part["entries"], json!([]));
                    assert_eq!(rebuilt.len(), 500);
                    assert_eq!(chunk["index"], 500);
                    assert_eq!(chunk["offset"], bytes.len());
                    assert_eq!(chunk["total_bytes"], compact.len());
                    let data = STANDARD.decode(chunk["data_base64"].as_str().unwrap()).unwrap();
                    assert!(!data.is_empty());
                    bytes.extend(data);
                    chunks += 1;
                    if bytes.len() < compact.len() {
                        assert_eq!(chunk["next_offset"], bytes.len());
                    } else {
                        assert_eq!(bytes, compact);
                        assert_eq!(chunk.get("next_offset"), Some(&Value::Null));
                        rebuilt.push(serde_json::from_slice(&bytes).unwrap());
                        bytes.clear();
                    }
                } else {
                    assert!(bytes.is_empty());
                    let items: Vec<Entry> = serde_json::from_value(part["entries"].clone()).unwrap();
                    assert!(!items.is_empty());
                    rebuilt.extend(items);
                }
                assert_eq!(part["next"], rebuilt.len());
                assert_eq!(part["more"], rebuilt.len() < entries.len());
                if rebuilt.len() == entries.len() {
                    break;
                }
                query = format!("from={}&offset={}&rev={rev}", rebuilt.len(), bytes.len());
            }
            assert!(chunks >= 3);
            assert_eq!(rebuilt, entries);
            let last = page(&app, path, &format!("from=500&rev={rev}&offset={}", compact.len() - 1), &rev).await;
            assert_eq!(last["next"], 501);
            assert_eq!(last["chunk"]["data_base64"], STANDARD.encode(&compact[compact.len() - 1..]));
            for bad in [
                "from=-1", "from=+1", "from=1&fr%6Fm=2", "from=9007199254740992", "limit=0",
                "limit=1&limit=1", "limit=2.5", "limit=18446744073709551616", "offset", "offset=%FF",
                "offset=-1", "offset=0&offset=0", "offset=9007199254740992", "from=500&offset=1",
                &format!("offset=1&rev={rev}"), &format!("from=502&offset=1&rev={rev}"),
                &format!("from=500&offset={}&rev={rev}", compact.len()),
            ] {
                let req = window_request("GET", &format!("{path}?{bad}"), Value::Null, &[]);
                rejected(app.clone().oneshot(req).await.unwrap(), StatusCode::BAD_REQUEST, "bad_request").await;
            }
        }
    }

    #[tokio::test]
    async fn only_one_note_edit_wins_and_invalidates_pages_and_chunks() {
        if !isolated_router_test("only_one_note_edit_wins_and_invalidates_pages_and_chunks") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let app = dictionary_app(root.path());
        let entries = large_dictionary().split_off(499);
        for path in [GLOBAL, PROJECT] {
            full(&app, path, "PUT", &[], &entries).await;
            let base = full(&app, path, "GET", &[], &entries).await;
            let first = page(&app, path, "from=0", &base).await;
            assert_eq!(first["entries"], json!([entries[0]]));
            assert_eq!(first["next"], 1);
            let chunk = page(&app, path, &format!("from=1&rev={base}"), &base).await;
            let offset = chunk["chunk"]["next_offset"].as_u64().unwrap();
            let mut a = entries.clone();
            let mut b = entries.clone();
            a[0].note = "one".into();
            b[0].note = "two".into();
            let left = window_request("PUT", path, json!({"entries":a}), &[&base]);
            let right = window_request("PUT", &format!("{path}?rev={base}"), json!({"entries":b}), &[]);
            let (left, right) = tokio::join!(app.clone().oneshot(left), app.clone().oneshot(right));
            let (left, right) = (left.unwrap(), right.unwrap());
            let (ok, conflict, winner) = if left.status().is_success() { (left, right, a) } else { (right, left, b) };
            let changed = if path == GLOBAL { "dictionary_changed" } else { "project_changed" };
            rejected(conflict, StatusCode::CONFLICT, changed).await;
            assert_eq!(ok.status(), StatusCode::OK);
            let saved = ok.headers()[revision_header(path)].to_str().unwrap().to_owned();
            assert_ne!(saved, base);
            for query in [format!("from=1&rev={base}"), format!("from=1&offset={offset}&rev={base}")] {
                let req = window_request("GET", &format!("{path}?{query}"), Value::Null, &[]);
                rejected(app.clone().oneshot(req).await.unwrap(), StatusCode::CONFLICT, changed).await;
            }
            assert_eq!(saved, full(&app, path, "GET", &[], &winner).await);
        }
    }

    #[tokio::test]
    async fn broken_and_read_only_dictionaries_are_not_overwritten() {
        if !isolated_router_test("broken_and_read_only_dictionaries_are_not_overwritten") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let app = dictionary_app(root.path());
        let entry = Entry { id: "rule".into(), find: "hello".into(), ..Default::default() };
        for (path, file) in [
            (GLOBAL, pron_dict::global_path(root.path())),
            (PROJECT, root.path().join("workspace/dictsnapshot/dictionary.json")),
        ] {
            let entries = std::slice::from_ref(&entry);
            let saved = full(&app, path, "PUT", &[], entries).await;
            let before = std::fs::read(&file).unwrap();
            let invalid = window_request("PUT", path, json!({"entries":[entry, entry]}), &[]);
            rejected(app.clone().oneshot(invalid).await.unwrap(), StatusCode::BAD_REQUEST, "dict-invalid").await;
            let original = std::fs::metadata(&file).unwrap().permissions();
            let mut readonly = original.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&file, readonly).unwrap();
            let put = window_request("PUT", path, json!({"entries":[]}), &[]);
            let response = app.clone().oneshot(put).await.unwrap();
            std::fs::set_permissions(&file, original).unwrap();
            rejected(response, StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed").await;
            assert_eq!(std::fs::read(&file).unwrap(), before);
            assert_eq!(full(&app, path, "GET", &[], entries).await, saved);
            std::fs::write(&file, b"{broken").unwrap();
            for method in ["GET", "PUT"] {
                let req = window_request(method, path, json!({"entries":[]}), &[]);
                rejected(app.clone().oneshot(req).await.unwrap(), StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed").await;
                assert_eq!(std::fs::read(&file).unwrap(), b"{broken");
            }
        }
    }

    #[tokio::test]
    async fn spell_numerals_keeps_block_positions_and_does_not_save() {
        let root = tempfile::tempdir().unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let files = || {
            let mut paths: Vec<_> = std::fs::read_dir(root.path()).unwrap().map(|e| e.unwrap().path()).collect();
            paths.sort();
            paths
        };
        let before = files();
        let path = "/text/spell-numerals";
        let british = json!({"text":"03/04/2026", "lang":"EN-gb", "engine":"other"});
        let body = json!({"locale":"en-US", "blocks":[
            british,
            {"text":"42", "lang":"de", "engine":"other"},
            {"text":"[pause 500] 2", "lang":"ru", "engine":"other"},
            {"text":"角度90°", "lang":"zh", "engine":"other"},
            {"text":"  unchanged\n", "lang":"en", "engine":"other"},
            {"text":"(say 12 softly)", "lang":"en", "engine":crate::engines::models::DRAMA_TTS},
            {"text":"(say 12 softly)", "lang":"en", "engine":"other"},
            british
        ]});
        let date = "the third of April twenty twenty-six";
        let (status, response) = send(&app, request("POST", path, body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response, json!({"blocks":[date, null, "[pause 500] два", "角度九十度",
            "  unchanged\n", "(say 12 softly)", "(say twelve softly)", date]}));
        let empty = json!({"locale":"fr","blocks":[]});
        assert_eq!(send(&app, request("POST", path, empty)).await, (StatusCode::OK, json!({"blocks":[]})));
        for bad in [
            json!({"locale":1,"blocks":[]}),
            json!({"locale":"en","blocks":[british, {"text":42,"lang":"en","engine":"other"}]}),
            json!({"locale":"en","blocks":[{"text":"42","lang":"en"}]}),
            json!({"locale":"en","blocks":["42"]}),
            json!({"locale":"en","blocks":[["42","en","other"]]}),
            json!(["en",[]]),
        ] {
            assert!(send(&app, request("POST", path, bad)).await.0.is_client_error());
        }
        assert_eq!(files(), before);
    }

    #[tokio::test]
    async fn preview_preserves_the_response_shape_and_missing_project_errors() {
        let root = tempfile::tempdir().unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let (status, preview) = send(&app, request("POST", "/text/prepare", json!({ "text": "Hello" }))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            preview,
            json!({
                "prepared": {
                    "text": "Hello", "engine_text": "Hello", "steps": [], "unknown": [],
                    "ignored": { "accent": false, "phonemes": false, "stress": false, "unknown_tags": [] },
                    "ignored_phonemes": [], "broken": []
                },
                "words": [], "stress_applied": false, "stress_missing": false
            })
        );
        for (method, uri, body, expected_status, code) in [
            (
                "POST",
                "/text/prepare",
                json!({ "text": "Hello", "pid": "absent" }),
                StatusCode::BAD_REQUEST,
                "prepare-failed",
            ),
            (
                "GET",
                "/projects/absent/dictionary-counts",
                Value::Null,
                StatusCode::NOT_FOUND,
                "project_missing",
            ),
            (
                "GET",
                "/projects/absent/unknown-words",
                Value::Null,
                StatusCode::BAD_REQUEST,
                "unknown-words-failed",
            ),
        ] {
            let (status, error) = send(&app, request(method, uri, body)).await;
            assert_eq!(status, expected_status, "{uri}");
            assert_eq!(error["error"], code);
            assert!(!error["detail"].as_str().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn dictionary_replacement_validates_before_saving_and_keeps_entry_order() {
        let root = tempfile::tempdir().unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let entries = vec![
            Entry {
                id: "second".into(),
                find: "cat".into(),
                say: "kitten".into(),
                ..Default::default()
            },
            Entry {
                id: "first".into(),
                find: "dog".into(),
                say: "puppy".into(),
                ..Default::default()
            },
        ];
        let expected = json!({ "entries": entries });
        let (status, saved) = send(&app, request("PUT", "/dictionary", expected.clone())).await;
        assert_eq!((status, saved), (StatusCode::OK, expected.clone()));
        let before = std::fs::read(pron_dict::global_path(root.path())).unwrap();
        let (status, error) = send(&app, request("PUT", "/dictionary", json!({ "entries": [entries[0], entries[0]] }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "dict-invalid");
        assert_eq!(std::fs::read(pron_dict::global_path(root.path())).unwrap(), before);
        assert_eq!(
            send(&app, request("GET", "/dictionary", Value::Null)).await,
            (StatusCode::OK, expected)
        );
    }

    #[tokio::test]
    async fn project_reports_keep_their_json_envelopes() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let mut project = crate::speech::from_text("Report", "iPhone iPhone", "Narrator");
        project.settings.lang = "ru".into();
        let pid = crate::platform::ids::new_id();
        let path = crate::platform::workspace::project_file(&state.workspace, &pid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();
        let app = router().with_state(state);
        let (status, counts) = send(&app, request("GET", &format!("/projects/{pid}/dictionary-counts"), Value::Null)).await;
        assert_eq!((status, counts), (StatusCode::OK, json!({ "counts": {} })));
        let (status, words) = send(&app, request("GET", &format!("/projects/{pid}/unknown-words"), Value::Null)).await;
        assert_eq!(
            (status, words),
            (
                StatusCode::OK,
                json!({
                    "words": [{ "word": "iPhone", "count": 2, "why": "unread" }], "stress_checked": false
                })
            )
        );
    }

    async fn import_body(app: &Router, body: String) -> (StatusCode, Value) {
        send(
            app,
            Request::builder()
                .method("POST")
                .uri("/dictionary/import")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=import-boundary")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    const PART: &str = "--import-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"my.dic\"\r\n\r\ncat=kitten\r\n";

    #[tokio::test]
    async fn dictionary_import_returns_entries_without_saving_them() {
        let root = tempfile::tempdir().unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let (status, imported) = import_body(&app, format!("{PART}--import-boundary--\r\n")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(imported["source"], "my.dic");
        assert_eq!(imported["entries"][0]["find"], "cat");
        assert_eq!(imported["entries"][0]["say"], "kitten");
        assert!(!pron_dict::global_path(root.path()).exists());
        let (status, error) = import_body(&app, "--import-boundary--\r\n".into()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error, json!({ "error": "bad_request", "detail": "no file" }));
    }

    #[tokio::test]
    async fn a_malformed_part_after_a_valid_dictionary_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let (status, error) = import_body(
            &app,
            format!("{PART}--import-boundary\r\ninvalid header\r\n\r\nignored\r\n--import-boundary--\r\n"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["error"], "bad_request");
        assert_ne!(error["detail"], "no file");
        assert!(error["detail"].as_str().is_some_and(|detail| !detail.is_empty()));
        assert!(!pron_dict::global_path(root.path()).exists());
    }
    #[tokio::test]
    async fn the_project_carries_no_dictionary_but_its_own_route_does() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let mut project = crate::speech::from_text("P", "Замок стоял.", "Narrator");
        project.dictionary = vec![Entry { id: "e1".into(), find: "замок".into(), say: "з+амок".into(), ..Default::default() }];
        crate::speech::save(&ws, "proj1", &project).unwrap();
        let app = crate::build_router(state);
        // полный маршрут защищён проверкой Host: без него студия отвечает только своему окну
        let local = |method: &str, uri: &str, body: Value| {
            let mut made = request(method, uri, body);
            made.headers_mut().insert(header::HOST, "127.0.0.1:8797".parse().unwrap());
            made
        };
        let (status, shown) = send(&app, local("GET", "/projects/proj1", json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["dictionary"], json!([]), "словарь не едет вместе с проектом");
        let (status, listed) = send(&app, local("GET", "/projects/proj1/dictionary", json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["entries"][0]["id"], "e1");
        // окно правит словарь отдельным маршрутом, затем сохраняет проект тем, что получило, — словарь не теряется
        let (status, saved) = send(
            &app,
            local("PUT", "/projects/proj1/dictionary", json!({ "entries": [{ "id": "e2", "find": "кот", "say": "кот" }] })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["entries"][0]["id"], "e2");
        let (status, again) = send(&app, local("PUT", "/projects/proj1", shown)).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        let (_, listed) = send(&app, local("GET", "/projects/proj1/dictionary", json!({}))).await;
        assert_eq!(listed["entries"].as_array().unwrap().len(), 1, "проект без словаря не стирает сохранённый словарь");
        assert_eq!(listed["entries"][0]["id"], "e2");
    }

    #[tokio::test]
    async fn a_window_saves_the_project_dictionary_as_the_window() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        crate::speech::save(&ws, "dict1", &crate::speech::from_text("P", "Hello", "Narrator")).unwrap();
        let mut events = crate::app::events::subscribe();
        let app = crate::build_router(state);
        let request = Request::builder()
            .method("PUT")
            .uri("/projects/dict1/dictionary")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::HOST, "127.0.0.1:8797")
            .header("x-speech-window", "window-one")
            .body(Body::from(json!({ "entries": [{ "id": "e1", "find": "cat", "say": "kitten" }] }).to_string()))
            .unwrap();
        let (status, saved) = send(&app, request).await;
        assert_eq!((status, saved["entries"][0]["id"].as_str()), (StatusCode::OK, Some("e1")));
        // сохранение словаря принадлежит окну, а не студии: иначе окно считает собственную правку чужой.
        // The events channel is one for the whole process: parallel tests publish theirs too, so read on until
        // the change of this project comes.
        let notice: Value = std::iter::from_fn(|| events.try_recv().ok())
            .take(64)
            .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
            .find(|event| event["pid"].as_str() == Some("dict1"))
            .expect("a project change was published");
        assert_eq!((notice["changed"].as_str(), notice["pid"].as_str(), notice["by"].as_str()), (Some("project"), Some("dict1"), Some("window:window-one")));
    }

    #[tokio::test]
    async fn a_stale_dictionary_save_is_refused_and_a_fresh_one_is_taken() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        crate::speech::save(&ws, "dict2", &crate::speech::from_text("P", "Hello", "Narrator")).unwrap();
        let app = crate::build_router(state);
        let local = |method: &str, uri: &str, rev: Option<u64>, body: Value| {
            let mut made = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "127.0.0.1:8797")
                .header("x-speech-window", "window-dict")
                .body(Body::from(body.to_string()))
                .unwrap();
            if let Some(rev) = rev {
                made.headers_mut().insert("x-project-rev", rev.to_string().parse().unwrap());
            }
            made
        };
        let read = app.clone().oneshot(local("GET", "/projects/dict2", None, json!({}))).await.unwrap();
        let rev: u64 = read.headers().get("x-project-rev").expect("a whole project answer names its revision").to_str().unwrap().parse().unwrap();
        // пока окно правит словарь, проект сохраняет кто-то другой
        crate::speech::save(&ws, "dict2", &crate::speech::from_text("P", "Another", "Narrator")).unwrap();
        let (status, error) = send(&app, local("PUT", "/projects/dict2/dictionary", Some(rev), json!({ "entries": [] }))).await;
        assert_eq!((status, error["error"].as_str()), (StatusCode::CONFLICT, Some("project_changed")));
        assert!(crate::speech::load(&ws, "dict2").unwrap().dictionary.is_empty(), "отвергнутая правка не записалась");
        // перечитанное состояние словарь заменить можно
        let read = app.clone().oneshot(local("GET", "/projects/dict2", None, json!({}))).await.unwrap();
        let fresh: u64 = read.headers().get("x-project-rev").unwrap().to_str().unwrap().parse().unwrap();
        let (status, saved) = send(&app, local("PUT", "/projects/dict2/dictionary", Some(fresh), json!({ "entries": [{ "id": "e2", "find": "cat", "say": "kitten" }] }))).await;
        assert_eq!((status, saved["entries"][0]["id"].as_str()), (StatusCode::OK, Some("e2")));
        assert_eq!(crate::speech::load(&ws, "dict2").unwrap().dictionary[0].id, "e2");
    }

    #[tokio::test]
    async fn dictionary_routes_tell_a_missing_project_from_a_broken_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let mut project = crate::speech::from_text("P", "Hello", "Narrator");
        project.dictionary.clear();
        std::fs::create_dir_all(ws.join("broken1")).unwrap();
        std::fs::write(crate::speech::project_path(&ws, "broken1"), serde_json::to_vec(&project).unwrap()).unwrap();
        std::fs::write(ws.join("broken1").join("dictionary.json"), "{ not json").unwrap();
        let app = router().with_state(state);
        for (method, uri, body, expected) in [
            ("GET", "/projects/absent1/dictionary", Value::Null, (StatusCode::NOT_FOUND, "no_project")),
            ("PUT", "/projects/absent1/dictionary", json!({ "entries": [] }), (StatusCode::NOT_FOUND, "no_project")),
            ("GET", "/projects/broken1/dictionary", Value::Null, (StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed")),
            ("PUT", "/projects/broken1/dictionary", json!({ "entries": [] }), (StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed")),
        ] {
            let (status, error) = send(&app, request(method, uri, body)).await;
            assert_eq!((status, error["error"].as_str().unwrap_or_default()), expected, "{method} {uri}: {error}");
        }
    }
}
