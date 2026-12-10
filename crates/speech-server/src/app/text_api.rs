//! Маршруты подготовки текста: глобальный словарь произношения, импорт словарей Balabolka, предпросмотр подготовки
//! блока с трассировкой слоёв, счётчики срабатываний словаря и слова проекта, которых нет ни в одном словаре.

use axum::extract::{Multipart, Path as AxPath, Query, State};
use axum::http::{HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::text::pron_dict;
use crate::text::pron_dict::Entry;
use crate::speech::{self, PrepareText, SpeechPaths};
use crate::AppState;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/text/prepare", post(prepare))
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

/// Заголовок с токеном содержимого глобального словаря: страница, прочитанная с ним, сохраняется, только пока файл тот же.
const DICTIONARY_REV_HEADER: &str = "x-dictionary-rev";

/// Чтение, сверка токена и запись глобального словаря — одно критическое сечение: две страницы с одним токеном не должны
/// обе пройти сверку и заменить одна другую.
static GLOBAL_DICTIONARY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn global_answer(token: String, body: EntriesResponse) -> Response {
    ([(HeaderName::from_static(DICTIONARY_REV_HEADER), token)], Json(body)).into_response()
}

/// GET /dictionary[?rev=] — глобальные записи сверху вниз; `rev` — токен, с которым прочитана предыдущая страница: страница,
/// прочитанная после чужой правки, им отклоняется.
async fn get_global(State(st): State<AppState>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let root = st.repo_root.clone();
    // the load and the token are one critical section, off the async workers: a large dictionary must not block a reactor
    let done = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Response, String> {
        let _writing = GLOBAL_DICTIONARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = pron_dict::load_global(&root);
        let token = pron_dict::revision(&entries);
        if let Some(wanted) = q.get("rev").filter(|wanted| **wanted != token) {
            return Err(format!(
                "{}: the global dictionary was saved after revision {wanted} (it is at {token}): read its pages again",
                crate::app::PROJECT_CHANGED
            ));
        }
        Ok(global_answer(token, EntriesResponse { entries }))
    }))
    .await);
    match done {
        Ok(Ok(answer)) => answer,
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "dictionary_failed", e),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct EntriesBody {
    entries: Vec<Entry>,
}

/// GET /projects/{pid}/dictionary — записи словаря проекта сверху вниз. Проект приходит окну без словаря, и он
/// спрашивает его отдельно, когда окно словаря открыто: словарь бывает в сотню тысяч записей. The answer names the
/// revision both the rules and the project were read at, as one snapshot.
async fn get_project_dictionary(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let ws = st.workspace.clone();
    let done = joined(
        tokio::task::spawn_blocking(move || -> Result<(Vec<Entry>, u64), (StatusCode, String)> {
            project_exists(&ws, &pid)?;
            let (project, rev) =
                crate::speech::load_with_revision(&ws, &pid).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            Ok((project.dictionary, rev))
        })
        .await,
    );
    match done {
        Ok(Ok((entries, rev))) => {
            let mut response = Json(EntriesResponse { entries }).into_response();
            response.headers_mut().insert(crate::app::REV_HEADER, axum::http::HeaderValue::from(rev));
            response
        }
        Ok(Err((status, e))) => dictionary_failure(status, e),
        Err(r) => r,
    }
}

/// PUT /projects/{pid}/dictionary — заменить словарь проекта целиком (порядок записей — порядок срабатывания).
async fn put_project_dictionary(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<EntriesBody>) -> Response {
    let entries = body.entries;
    let answered = entries.clone();
    let saved = entries.clone();
    let ws = st.workspace.clone();
    let done = joined(
        tokio::task::spawn_blocking(crate::app::carry(move || -> Result<(), (StatusCode, String)> {
            project_exists(&ws, &pid)?;
            // The save inside `speech::edit` validates the whole project, the rules included, in this blocking task: a
            // large imported dictionary is compiled once, not on an async worker and not twice. A refused list is told
            // apart on the error path alone, where the second compile cannot cost the service anything.
            crate::speech::edit(&ws, &pid, |project| project.dictionary = entries)
                .map_err(|e| match pron_dict::validate(&saved) {
                    Err(_) => (StatusCode::BAD_REQUEST, e),
                    Ok(()) => (StatusCode::INTERNAL_SERVER_ERROR, e),
                })
        }))
        .await,
    );
    match done {
        Ok(Ok(())) => Json(EntriesResponse { entries: answered }).into_response(),
        Ok(Err((StatusCode::BAD_REQUEST, e))) => refuse(StatusCode::BAD_REQUEST, "dict-invalid", e),
        Ok(Err((status, e))) => dictionary_failure(status, e),
        Err(r) => r,
    }
}

/// Проект, о котором спрашивает маршрут словаря: id, не называющий проект, — 404 `no_project`, а проект или его
/// отдельный словарь, который не читается, — 500.
fn project_exists(workspace: &std::path::Path, pid: &str) -> Result<(), (StatusCode, String)> {
    let missing = || (StatusCode::NOT_FOUND, t!("speech-no-project", pid = pid.to_string()));
    if !crate::platform::workspace::is_pid(pid) {
        return Err(missing());
    }
    let file = crate::speech::project_path(workspace, pid);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, format!("{}: {e}", file.display()))),
    };
    let project: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{}: {e}", file.display())))?;
    if project.get("kind").and_then(serde_json::Value::as_str) != Some(crate::speech::KIND) {
        return Err(missing());
    }
    Ok(())
}

fn dictionary_failure(status: StatusCode, detail: String) -> Response {
    let code = if status == StatusCode::NOT_FOUND { "no_project" } else { "dictionary_failed" };
    refuse(status, code, detail)
}

/// PUT /dictionary[?rev=] — заменить глобальный словарь целиком (порядок записей — порядок срабатывания); с `rev` — только
/// если список прочитан на этом же содержимом.
async fn put_global(State(st): State<AppState>, Query(q): Query<std::collections::HashMap<String, String>>, Json(body): Json<EntriesBody>) -> Response {
    let root = st.repo_root.clone();
    // the whole check-and-save is one critical section on a blocking worker: bulk validation and persistence stay off the
    // async workers that serve every other request and event stream
    let done = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Response, (StatusCode, String)> {
        let _writing = GLOBAL_DICTIONARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = pron_dict::revision(&pron_dict::load_global(&root));
        if let Some(wanted) = q.get("rev").filter(|wanted| **wanted != current) {
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "{}: the global dictionary was saved after revision {wanted} (it is at {current}): read its pages again",
                    crate::app::PROJECT_CHANGED
                ),
            ));
        }
        match pron_dict::save_global(&root, &body.entries) {
            Ok(()) => Ok(global_answer(pron_dict::revision(&body.entries), EntriesResponse { entries: body.entries })),
            Err(e) => Err((StatusCode::BAD_REQUEST, e)),
        }
    }))
    .await);
    match done {
        Ok(Ok(answer)) => answer,
        Ok(Err((status, e))) if status == StatusCode::CONFLICT => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err((_, e))) => refuse(StatusCode::BAD_REQUEST, "dict-invalid", e),
        Err(r) => r,
    }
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
                "stress_applied": false, "stress_missing": false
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
        // сохранение словаря принадлежит окну, а не студии: иначе окно считает собственную правку чужой
        let notice: Value = serde_json::from_str(&events.try_recv().expect("a project change was published")).unwrap();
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
    async fn a_project_dictionary_page_is_bound_to_the_revision_it_was_read_at() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = state.workspace.clone();
        let mut project = crate::speech::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![Entry { id: "first".into(), find: "hello".into(), say: "hi".into(), ..Default::default() }];
        crate::speech::save(&ws, "pages1", &project).unwrap();
        let app = crate::build_router(state);
        let window = |method: &str, uri: &str, rev: Option<u64>, body: Value| {
            let mut made = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "127.0.0.1:8797")
                .header("x-speech-window", "window-pages")
                .body(Body::from(body.to_string()))
                .unwrap();
            if let Some(rev) = rev {
                made.headers_mut().insert("x-project-rev", rev.to_string().parse().unwrap());
            }
            made
        };
        // the page names the revision it was read at, so the next page and the save carry it back
        let read = app.clone().oneshot(window("GET", "/projects/pages1/dictionary?rev=1", None, json!({}))).await.unwrap();
        assert_eq!((read.status(), read.headers()["x-project-rev"].to_str().unwrap()), (StatusCode::OK, "1"));
        // another window saves the list between pages: the page read at the old revision is refused, not paged anew
        crate::speech::edit(&ws, "pages1", |project| {
            project.dictionary = vec![
                Entry { id: "second".into(), find: "cat".into(), say: "kitten".into(), ..Default::default() },
                Entry { id: "third".into(), find: "dog".into(), say: "puppy".into(), ..Default::default() },
            ];
        })
        .unwrap();
        let stale_page = app.clone().oneshot(window("GET", "/projects/pages1/dictionary?rev=1", None, json!({}))).await.unwrap();
        assert_eq!(stale_page.status(), StatusCode::CONFLICT);
        let fresh_page = app.clone().oneshot(window("GET", "/projects/pages1/dictionary?rev=2", None, json!({}))).await.unwrap();
        assert_eq!(fresh_page.status(), StatusCode::OK, "the page read at the current revision is served");
        assert_eq!(fresh_page.headers()["x-project-rev"].to_str().unwrap(), "2");
        // the project and its dictionary name the same revision, the one both were read at
        let project_read = app.clone().oneshot(window("GET", "/projects/pages1", None, json!({}))).await.unwrap();
        assert_eq!((project_read.status(), project_read.headers()["x-project-rev"].to_str().unwrap()), (StatusCode::OK, "2"));
        let shown: Value = serde_json::from_slice(&to_bytes(project_read.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(shown["dictionary"], json!([]), "the project answer still carries no dictionary");
        // a list assembled from the old page cannot replace the new one even with the same window's mark
        let stale_save = app
            .clone()
            .oneshot(window(
                "PUT",
                "/projects/pages1/dictionary?rev=1",
                None,
                json!({ "entries": [{ "id": "assembled", "find": "x", "say": "x" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(stale_save.status(), StatusCode::CONFLICT);
        assert_eq!(crate::speech::load(&ws, "pages1").unwrap().dictionary.len(), 2, "the refused page does not change the rules");
        let accepted = app
            .clone()
            .oneshot(window(
                "PUT",
                "/projects/pages1/dictionary?rev=2",
                None,
                json!({ "entries": [{ "id": "assembled", "find": "x", "say": "x" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(accepted.status(), StatusCode::OK);
        assert_eq!(crate::speech::load(&ws, "pages1").unwrap().dictionary[0].id, "assembled");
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

    #[tokio::test]
    async fn a_global_dictionary_page_names_its_token_and_a_stale_save_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let entries = vec![Entry { id: "g1".into(), find: "кот".into(), say: "кот".into(), ..Default::default() }];
        pron_dict::save_global(root.path(), &entries).unwrap();
        let app = router().with_state(AppState::new(root.path()));
        let read = app.clone().oneshot(request("GET", "/dictionary", Value::Null)).await.unwrap();
        assert_eq!(read.status(), StatusCode::OK);
        let token = read.headers().get("x-dictionary-rev").expect("the page names the content it was read from").to_str().unwrap().to_string();
        let first: Value = serde_json::from_slice(&to_bytes(read.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(first["entries"][0]["id"], "g1");

        let stale = request("PUT", "/dictionary?rev=not-this-token", json!({ "entries": entries.clone() }));
        let refused = app.clone().oneshot(stale).await.unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        let body: Value = serde_json::from_slice(&to_bytes(refused.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["error"], crate::app::PROJECT_CHANGED, "a list read from another content cannot replace this one");

        let fresh = request("PUT", &format!("/dictionary?rev={token}"), json!({ "entries": [{ "id": "g2", "find": "пёс", "say": "пёс" }] }));
        assert_eq!(app.clone().oneshot(fresh).await.unwrap().status(), StatusCode::OK);
        let after = pron_dict::load_global(root.path());
        assert_eq!(after.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["g2"]);
    }
}
