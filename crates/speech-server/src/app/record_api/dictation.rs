use super::{app, models, record, say_api, tools, AppState};
use crate::audio::wavio;
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const IDLE: Duration = Duration::from_secs(15);
const LIMIT: Duration = Duration::from_secs(90);

#[derive(Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Start {
        device: Option<String>,
        lang: String,
        engine: Option<String>,
        #[serde(default)]
        names: Vec<String>,
    },
    Meter { session: String },
    Draft { session: String },
    Finish { session: String },
    Cancel { session: String },
}

type Failure = (StatusCode, &'static str);
const INVALID: Failure = (StatusCode::BAD_REQUEST, "invalid_dictation");
const FORBIDDEN: Failure = (StatusCode::FORBIDDEN, "mic_only_person");
const STALE: Failure = (StatusCode::CONFLICT, "dictation_session");
const BUSY: Failure = (StatusCode::CONFLICT, "record_busy");
const CAPTURE: Failure = (StatusCode::INTERNAL_SERVER_ERROR, "record_failed");
const PACK: Failure = (StatusCode::CONFLICT, "dictation_tinyasr_pack");
const MODEL: Failure = (StatusCode::SERVICE_UNAVAILABLE, "dictation_asr");

mod stream;

enum Recognize {
    File(Arc<dyn Fn(&[f32], u32) -> Result<String, Failure> + Send + Sync>),
    Stream(stream::Stream),
}

type Pending = Box<dyn FnOnce() -> Result<Value, Failure>>;

impl Recognize {
    // Queue the draft under the lease lock so a concurrent finish cannot
    // overtake it. Neither inference nor waiting for an answer holds the lock.
    fn submit(&self, snapshot: (Vec<f32>, u32), finish: bool) -> Result<Pending, Failure> {
        match self {
            Self::File(recognize) => {
                let recognize = recognize.clone();
                Ok(Box::new(move || {
                    let text = recognize(&snapshot.0, snapshot.1)?;
                    Ok(json!({"text":text, "final":finish}))
                }))
            }
            Self::Stream(stream) => {
                let result = stream.submit(snapshot, finish)?;
                Ok(Box::new(move || result.recv().map_err(|_| MODEL)?))
            }
        }
    }
}

struct Session {
    owner: String,
    token: String,
    started: Instant,
    last: Instant,
    recording: record::Dictation,
    recognize: Recognize,
    drafting: bool,
}

impl Session {
    fn expired(&self) -> bool {
        self.last.elapsed() >= IDLE || self.started.elapsed() >= LIMIT
    }
}

type Open = dyn Fn(&AppState, Option<String>, String, &str, Vec<String>, Value, bool) -> Result<(record::Dictation, Recognize), Failure> + Send + Sync;

#[derive(Clone)]
pub(in crate::app) struct Sessions {
    active: Arc<Mutex<Option<Session>>>,
    open: Arc<Open>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            active: Arc::default(),
            open: Arc::new(|state, device, lang, engine, names, selection, tinyasr| {
                let recognize = local(state, lang, engine, names, selection.clone(), tinyasr)?;
                check_selection(&state.models_root, &selection)?;
                let recording = record::Dictation::start(device).map_err(|error| {
                    if error == t!("record-busy") { BUSY } else { CAPTURE }
                })?;
                Ok((recording, recognize))
            }),
        }
    }
}

fn owner(headers: &HeaderMap) -> Result<String, Failure> {
    if tools::by_agent(headers) || headers.get_all(header::ORIGIN).iter().count() != 1
        || !app::guard::local_origin(headers) || headers.get_all("x-speech-window").iter().count() != 1
    {
        return Err(FORBIDDEN);
    }
    let window = headers["x-speech-window"].to_str().map_err(|_| FORBIDDEN)?;
    let actor = app::current_actor();
    if window.len() != 36 || Uuid::parse_str(window).is_err() || actor != format!("window:{window}") {
        return Err(FORBIDDEN);
    }
    Ok(actor)
}

pub(in crate::app) async fn handle(
    State(state): State<AppState>, Extension(sessions): Extension<Sessions>, request: Request,
) -> Response {
    handle_with(state, sessions, request, |state, language| async move {
        state.downloads.prepare_language(&language, "tinyasr").await.is_ok()
    }).await
}

async fn handle_with<F: std::future::Future<Output = bool>>(
    state: AppState, sessions: Sessions, request: Request, prepare: impl FnOnce(AppState, String) -> F,
) -> Response {
    let mut requested = None;
    let result = async {
        let actor = owner(request.headers())?;
        let bytes = axum::body::to_bytes(request.into_body(), 8192).await.map_err(|_| INVALID)?;
        let action: Action = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let workspace = state.workspace.clone();
        if let Action::Start { lang, .. } = &action { requested = Some(lang.clone()); }
        let start = requested.is_some();
        let retry = start.then(|| (state.clone(), actor.clone(), action.clone()));
        let worker = sessions.clone();
        let (mut result, effective) = tokio::task::spawn_blocking(move || {
            let mut effective = None;
            let result = worker.apply_with_language(&state, actor, action, &mut effective);
            (result, effective)
        }).await.map_err(|_| CAPTURE)?;
        if matches!(&result, Err(e) if *e == PACK) {
            if let (Some((state, actor, action)), Some(language)) = (retry, effective.as_deref()) {
                if !language.is_empty() && prepare(state.clone(), language.to_owned()).await {
                    result = tokio::task::spawn_blocking(move ||
                        sessions.apply_with_language(&state, actor, action, &mut None)
                    ).await.map_err(|_| CAPTURE)?;
                }
            }
        }
        if effective.is_some() { requested = effective; }
        let value = result?;
        if start {
            say_api::guard_mic(workspace);
        }
        Ok::<_, Failure>(value)
    }.await;
    let response = match result {
        Ok(response) => response,
        Err(PACK) => {
            let language = requested.unwrap_or_default();
            let packages: Vec<_> = crate::app::component_sessions::tinyasr::PACKS.iter()
                .filter(|(unit, _, _)| crate::app::component_sessions::tinyasr::languages_for(unit).contains(&language.as_str()))
                .map(|(unit, _, _)| *unit).collect();
            (PACK.0, Json(json!({"error":PACK.1,"args":{"language":language,"packages":packages}}))).into_response()
        }
        Err((status, code)) => (status, Json(json!({"error":code}))).into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}

fn base_language(lang: &str) -> bool {
    (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase())
}

impl Sessions {
    #[cfg(test)]
    fn apply(&self, state: &AppState, actor: String, action: Action) -> Result<Response, Failure> {
        self.apply_with_language(state, actor, action, &mut None)
    }

    fn apply_with_language(&self, state: &AppState, actor: String, action: Action, effective: &mut Option<String>) -> Result<Response, Failure> {
        let mut slot = self.active.lock().map_err(|_| CAPTURE)?;
        let token = match &action {
            Action::Start { device, lang, engine, names } => {
                let engine = engine.as_deref().unwrap_or("");
                let valid_language = lang == "auto" || match engine {
                    "tinyasr" => app::asr::tinyasr_language(lang).is_some(),
                    "" => base_language(lang) || app::asr::tinyasr_language(lang).is_some(),
                    _ => base_language(lang),
                };
                if !matches!(engine, "" | "parakeet" | "nemotron" | "whisper" | "tinyasr")
                    || !valid_language
                    || names.len() > 64 || names.iter().any(|n| n.trim().is_empty() || n.len() > 128
                        || !n.chars().all(|c| c.is_alphabetic() || " -'’".contains(c)))
                    || device.as_ref().is_some_and(|d| d.trim().is_empty() || d.len() > 512
                        || d.contains(['/', '\\', ':']) || d.chars().any(char::is_control))
                {
                    return Err(INVALID);
                }
                if slot.is_some() {
                    return Err(BUSY);
                }
                let selection = models::try_load_selection(&state.models_root).map_err(|_| MODEL)?;
                let mut language = lang.clone();
                let tinyasr = app::asr::tinyasr_requested(&selection, engine);
                if tinyasr {
                    if lang == "auto" {
                        if let Some(value) = selection.get("tinyasr_dictation_lang") {
                            let saved = value.as_str().filter(|value| models::is_selection_value("tinyasr_dictation_lang", value)).ok_or(MODEL)?;
                            language = saved.to_owned();
                        }
                    }
                    language = app::asr::tinyasr_options(&language).0;
                    *effective = Some(language.clone());
                    if language.is_empty() { return Err(PACK); }
                }
                *effective = Some(language.clone());
                let (recording, recognize) = (self.open)(state, device.clone(), language, engine, names.clone(), selection, tinyasr)?;
                let streaming = matches!(recognize, Recognize::Stream(_));
                let token = Uuid::new_v4().to_string();
                let now = Instant::now();
                *slot = Some(Session {
                    owner: actor, token: token.clone(), started: now, last: now, recording, recognize, drafting: false,
                });
                // The lease must outlive a disconnected start request, not depend on another window being open.
                let weak = Arc::downgrade(&self.active);
                let expected = token.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        let Some(active) = weak.upgrade() else { break };
                        let check = tokio::task::spawn_blocking({
                            let expected = expected.clone();
                            move || {
                                let mut slot = active.lock().unwrap_or_else(|p| p.into_inner());
                                let Some(current) = slot.as_ref().filter(|s| s.token == expected) else { return false };
                                if current.expired() {
                                    slot.take();
                                    return false;
                                }
                                true
                            }
                        });
                        if !matches!(check.await, Ok(true)) {
                            break;
                        }
                    }
                });
                return Ok(Json(json!({"session":token, "stream":streaming, "meter":true})).into_response());
            }
            Action::Draft { session } | Action::Meter { session } |
            Action::Finish { session } | Action::Cancel { session } => session,
        };
        let current = slot.as_mut().ok_or(STALE)?;
        if current.owner != actor {
            return Err(FORBIDDEN);
        }
        if current.token != *token {
            return Err(STALE);
        }
        if current.expired() {
            slot.take();
            return Err(STALE);
        }
        if matches!(action, Action::Meter { .. }) {
            // Same session and window as the draft. No lease renewal, recognition, or
            // background producer: aborting the single POST drops the sampler.
            let mut read = current.recording.level_reader();
            let levels = async_stream::stream! {
                while let Some(level) = read() {
                    yield Ok::<_, std::convert::Infallible>(axum::body::Bytes::copy_from_slice(&[level]));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            return Ok(([(header::CONTENT_TYPE, "application/octet-stream")],
                axum::body::Body::from_stream(levels)).into_response());
        }
        if matches!(action, Action::Draft { .. }) {
            if current.drafting {
                return Err(BUSY);
            }
            current.drafting = true;
            current.last = Instant::now();
            let pending = current.recording.draft().map_err(|_| CAPTURE)
                .and_then(|snapshot| current.recognize.submit(snapshot, false));
            drop(slot);
            let result = pending.and_then(|wait| wait());
            let mut slot = self.active.lock().map_err(|_| CAPTURE)?;
            let current = slot.as_mut().filter(|s| s.token == *token).ok_or(STALE)?;
            if current.expired() || result.is_err() {
                slot.take();
                return Err(result.err().unwrap_or(STALE));
            }
            current.drafting = false;
            return result.map(|value| Json(value).into_response());
        }
        let mut current = slot.take().ok_or(STALE)?;
        let path = current.recording.stop().map_err(|_| CAPTURE)?;
        drop(slot);
        if matches!(action, Action::Cancel { .. }) {
            return Ok(Json(json!({"ok":true})).into_response());
        }
        let (samples, rate) = wavio::read_mono_f32(&path).map_err(|_| CAPTURE)?;
        drop(current.recording);
        let wait = current.recognize.submit((samples, rate), true)?;
        wait().map(|value| Json(value).into_response())
    }
}

fn local(state: &AppState, lang: String, engine: &str, names: Vec<String>, selection: Value, tinyasr: bool) -> Result<Recognize, Failure> {
    if !tinyasr { check_selection(&state.models_root, &selection)?; }
    models::with_selection(&state.models_root, &selection, ||
        local_pinned(state, lang, engine, names, selection.clone(), tinyasr))
}

fn local_pinned(state: &AppState, lang: String, engine: &str, names: Vec<String>, selection: Value, tinyasr: bool) -> Result<Recognize, Failure> {
    let repo = &state.repo_root;
    let root = &state.models_root;
    let resolved_engine = if !tinyasr && engine.is_empty() && selection.get("asr_engine").is_none() {
        "parakeet"
    } else { engine };
    let choice = if tinyasr {
        if engine.is_empty() && lang != "auto" && app::asr::tinyasr_language(&lang).is_none() {
            return Err(INVALID);
        }
        let (_, units) = app::asr::tinyasr_options(&lang);
        let preferred = selection.get("tinyasr_pack").map(|value| value.as_str()
            .filter(|unit| models::is_selection_value("tinyasr_pack", unit)).ok_or(MODEL)).transpose()?;
        let snapshot = crate::engines::tinyasr::snapshot(repo, root).map_err(|_| MODEL)?;
        let unit = crate::engines::tinyasr::selected(&units, preferred, |unit|
            crate::app::component_sessions::tinyasr::active(&snapshot, unit)
        ).map_err(|_| PACK)?.ok_or(PACK)?;
        snapshot.acquire(unit).map_err(pack_acquire_failure)?;
        models::AsrChoice::TinyAsr(crate::engines::tinyasr::Choice::resolve(&snapshot, lang.clone(), &units, preferred)
            .map_err(|_| MODEL)?.ok_or(PACK)?)
    } else {
        if lang != "auto" && !base_language(&lang) {
            return Err(INVALID);
        }
        app::asr::choice_of(repo, root, &lang, "", resolved_engine).map_err(|_| MODEL)?
    };
    if let models::AsrChoice::TinyAsr(choice) = choice {
        // choice_of already resolved the explicit language and its pack.
        let root = root.clone();
        let selected = move || models::try_load_selection(&root).is_ok_and(|s| same_selection(&s, &selection));
        return stream::Stream::open(choice, selected, names).map(Recognize::Stream);
    }
    let whisper = matches!(choice, models::AsrChoice::CrisperWhisper { .. });
    if whisper && matches!(engine, "parakeet" | "nemotron") {
        return Err(MODEL);
    }
    let selected = if whisper { "whisper" } else { resolved_engine };
    if !app::asr::missing_parts(repo, root, selected).is_empty() {
        return Err(MODEL);
    }
    let root = root.clone();
    Ok(Recognize::File(Arc::new(move |samples, rate| {
        if samples.is_empty() {
            return Ok(String::new());
        }
        if !same_selection(&models::try_load_selection(&root).map_err(|_| MODEL)?, &selection) {
            return Err(MODEL);
        }
        let work = tempfile::tempdir().map_err(|_| CAPTURE)?;
        let wav = work.path().join("mono.wav");
        wavio::write_mono_f32(&wav, &wavio::to_16k(samples, rate), 16000).map_err(|_| CAPTURE)?;
        let prompt = (!names.is_empty() && whisper).then(|| names.join(", "));
        let mut asr = crate::engines::asr::build_engine(&choice, prompt).map_err(|_| MODEL)?;
        let segments = asr.transcribe(&wav, &lang).map_err(|_| MODEL)?;
        let text = dub_asr::join_text(segments.iter().map(|s| s.text.as_str()));
        Ok(spell(&text, &names))
    })))
}

fn pack_acquire_failure(error: anyhow::Error) -> Failure {
    if error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        PACK
    } else {
        MODEL
    }
}

fn same_selection(a: &Value, b: &Value) -> bool {
    models::same_selection_except_dictation_language(a, b)
}

fn check_selection(root: &std::path::Path, selection: &Value) -> Result<(), Failure> {
    if same_selection(&models::try_load_selection(root).map_err(|_| MODEL)?, selection) { Ok(()) } else { Err(MODEL) }
}

fn spell(text: &str, names: &[String]) -> String {
    if names.is_empty() { return text.to_owned(); }
    // Only Whisper accepts a prompt. Preserve the supplied spelling on complete word matches for every engine.
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let found = names.iter().filter_map(|name| {
            let end = rest.char_indices().nth(name.chars().count()).map_or(rest.len(), |(i, _)| i);
            (rest[..end].chars().count() == name.chars().count() && rest[..end].to_lowercase() == name.to_lowercase()
                && !rest[end..].starts_with(char::is_alphanumeric)
                && !out.ends_with(char::is_alphanumeric)).then_some((end, name))
        }).max_by_key(|(end, _)| *end);
        if let Some((end, name)) = found {
            out.push_str(name);
            rest = &rest[end..];
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
mod tinyasr_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, middleware::from_fn, routing::post, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    const ORIGIN: &str = "http://localhost:5173";
    const WINDOW: &str = "12345678-1234-4567-8123-123456789012";
    const OTHER: &str = "22345678-1234-4567-8123-123456789012";

    async fn send(api: &Router, body: Value, window: &str, origin: Option<&str>, agent: bool) -> (StatusCode, Value) {
        let mut req = Request::post("/record/dictation")
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-speech-window", window);
        if let Some(origin) = origin {
            req = req.header(header::ORIGIN, origin);
        }
        if agent {
            req = req.header("x-speech-agent", "test");
        }
        let response = api.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn post_json(api: &Router, body: Value) -> (StatusCode, Value) {
        send(api, body, WINDOW, Some(ORIGIN), false).await
    }

    #[tokio::test]
    async fn missing_pack_returns_choices_only_to_the_requesting_window() {
        use crate::app::component_sessions::tinyasr::{languages_for, PACKS};
        if tinyasr_tests::run_with_private_models() { return; }
        let _serial = record::CAPTURE_TEST.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let sessions = Sessions::default();
        // Simulate an unavailable language download; never fetch weights or open the mic.
        async fn offline(State(state): State<AppState>, Extension(sessions): Extension<Sessions>, request: axum::extract::Request) -> Response {
            handle_with(state, sessions, request, |_, _| std::future::ready(false)).await
        }
        let api = Router::new().route("/record/dictation", post(offline))
            .layer(Extension(sessions.clone()))
            .layer(from_fn(tools::track))
            .layer(from_fn(app::guard::origin_guard))
            .with_state(AppState::new(temp.path()));
        let body = json!({"op":"start","lang":"ru","engine":"tinyasr"});
        assert_eq!(post_json(&api, body.clone()).await, (PACK.0, json!({
            "error":"dictation_tinyasr_pack", "args":{"language":"ru", "packages":["tinyasr-en-ru-uk"]}
        })));
        assert_eq!(send(&api, body, WINDOW, Some(ORIGIN), true).await,
            (FORBIDDEN.0, json!({"error":FORBIDDEN.1})));
        models::set_selection(&temp.path().join("models"), "tinyasr_dictation_lang", "zh-Hant").unwrap();
        let (language, packages) = app::asr::tinyasr_options("zh-Hant");
        assert_eq!(post_json(&api, json!({"op":"start","lang":"auto","engine":"tinyasr"})).await,
            (PACK.0, json!({"error":PACK.1,"args":{"language":language,"packages":packages}})));
        assert!(record::in_use().is_none());
        let (_, data) = post_json(&api, json!({"op":"start","lang":"en","engine":"tinyasr"})).await;
        let options = data["args"]["packages"].as_array().unwrap();
        assert!(options.len() > 1 && options.iter().all(|id| crate::app::component_sessions::tinyasr::languages_for(id.as_str().unwrap()).contains(&"en")));
        for tag in ["ru", "zh-Hant", "uz-Cyrl"].into_iter().chain(
            PACKS.iter().flat_map(|(unit, _, _)| languages_for(unit).iter().copied()).filter(|tag| tag.contains('-'))
        ) {
            let packages: Vec<_> = PACKS.iter().filter(|(unit, _, _)| languages_for(unit).contains(&tag))
                .map(|entry| entry.0).collect();
            let alias = tag.to_ascii_uppercase().replace('-', "_");
            let body = json!({"op":"start","lang":alias,"engine":"tinyasr"});
            let expected = if packages.is_empty() {
                (INVALID.0, json!({"error":INVALID.1}))
            } else {
                (PACK.0, json!({"error":PACK.1,"args":{"language":tag,"packages":packages}}))
            };
            assert_eq!(post_json(&api, body.clone()).await, expected);
            assert_eq!(send(&api, body, WINDOW, None, false).await.0, FORBIDDEN.0);
            assert!(sessions.active.lock().unwrap().is_none());
            assert!(record::in_use().is_none());
        }
    }

    #[tokio::test]
    async fn window_lease_is_private_and_finish_waits_for_the_last_syllable() {
        if tinyasr_tests::run_with_private_models() { return; }
        let _serial = record::CAPTURE_TEST.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let mut state = AppState::new(temp.path());
        state.voices_dir = temp.path().join("voices");
        let mut events = app::events::subscribe();
        let opens = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let sessions = Sessions {
            active: Arc::default(),
            open: Arc::new({
                let opens = opens.clone();
                let reads = reads.clone();
                move |_, device, lang, engine, names, _, _| {
                    if engine == "tinyasr" {
                        let stream = stream::fixture(names)?;
                        let recording = record::Dictation::synthetic(
                            vec![0.5; 16000], vec![-0.5; 1600], Duration::ZERO,
                        ).map_err(|_| BUSY)?;
                        return Ok((recording, Recognize::Stream(stream)));
                    }
                    assert_eq!(device.as_deref(), Some("Mic"));
                    assert_eq!(engine, "whisper");
                    assert_eq!(lang, "ru");
                    assert_eq!(names, ["Анна"]);
                    let call = opens.fetch_add(1, Ordering::SeqCst);
                    let reads = reads.clone();
                    let recording = record::Dictation::synthetic(
                        vec![0.5, 0.0, 0.0, 0.25], vec![-0.5, -0.25], Duration::from_millis(230),
                    ).map_err(|_| BUSY)?;
                    Ok((recording, Recognize::File(Arc::new(move |pcm, rate| {
                        reads.fetch_add(1, Ordering::SeqCst);
                        if call == 2 {
                            return Err(MODEL);
                        }
                        assert_eq!(rate, 16000);
                        if pcm.len() == 4 {
                            assert_eq!(pcm, [0.5, 0.0, 0.0, 0.25]);
                            return Ok("Ан".into());
                        }
                        assert_eq!(pcm.len(), 6);
                        for (sample, expected) in pcm.iter().zip([0.5, 0.0, 0.0, 0.25, -0.5, -0.25]) {
                            assert!((sample - expected).abs() < 0.001);
                        }
                        Ok("Анна".into())
                    }))))
                }
            }),
        };
        let api = Router::new().route("/record/dictation", post(handle))
            .layer(Extension(sessions.clone()))
            .layer(from_fn(tools::track))
            .layer(from_fn(app::guard::origin_guard))
            .with_state(state.clone());
        let start = json!({"op":"start","lang":"ru","device":"Mic","engine":"whisper","names":["Анна"]});
        for invalid in [
            json!({"op":"start","lang":"ru","command":"send"}),
            json!({"op":"start","lang":"ru","layout":"en"}),
            json!({"op":"start","lang":"ru","device":"https://example.org"}),
            json!({"op":"start","lang":"ru","device":"C:\\user.wav"}),
        ] {
            assert_eq!(post_json(&api, invalid).await.0, INVALID.0);
        }
        let denied = [
            (WINDOW, None, false), (WINDOW, Some("https://foreign.example"), false),
            (WINDOW, Some(ORIGIN), true), ("short", Some(ORIGIN), false),
        ];
        for (window, origin, agent) in denied {
            assert_eq!(send(&api, start.clone(), window, origin, agent).await,
                (FORBIDDEN.0, json!({"error":"mic_only_person"})));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 0);
        let busy = record::Dictation::synthetic(vec![], vec![], Duration::ZERO).unwrap();
        assert_eq!(post_json(&api, start.clone()).await.0, BUSY.0);
        assert!(busy.draft().is_ok());
        drop(busy);
        let (code, reply) = post_json(&api, start.clone()).await;
        assert_eq!(code, StatusCode::OK);
        let token = &reply["session"];
        assert!(Uuid::parse_str(token.as_str().unwrap()).is_ok());
        assert_eq!(reply, json!({"session":token,"stream":false,"meter":true}));
        assert_eq!(send(&api, start.clone(), OTHER, Some(ORIGIN), false).await.0, BUSY.0);
        for op in ["draft", "meter", "finish", "cancel"] {
            let action = json!({"op":op,"session":token});
            for (window, origin, agent) in denied {
                assert_eq!(send(&api, action.clone(), window, origin, agent).await.0, FORBIDDEN.0);
            }
            assert_eq!(send(&api, action, OTHER, Some(ORIGIN), false).await.0, FORBIDDEN.0);
            assert_eq!(post_json(&api, json!({"op":op,"session":"wrong"})).await.0, STALE.0);
        }
        assert_eq!(opens.load(Ordering::SeqCst), 2);
        let last = sessions.active.lock().unwrap().as_ref().unwrap().last;
        let req = Request::post("/record/dictation")
            .header(header::HOST, "localhost").header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json").header("x-speech-window", WINDOW)
            .body(Body::from(json!({"op":"meter","session":token}).to_string())).unwrap();
        let meter = api.clone().oneshot(req).await.unwrap();
        assert_eq!(meter.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(meter.headers()[header::CONTENT_TYPE], "application/octet-stream");
        use futures_util::StreamExt;
        let mut levels = meter.into_body().into_data_stream();
        assert_eq!(&levels.next().await.unwrap().unwrap()[..], &[255]);
        assert_eq!(&levels.next().await.unwrap().unwrap()[..], &[0]);
        assert_eq!(sessions.active.lock().unwrap().as_ref().unwrap().last, last);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert!(record::stop().is_err());
        assert!(record::stop_only(&state.workspace.join(".mic-test.wav")).is_err());
        let draft = post_json(&api, json!({"op":"draft","session":token})).await;
        assert_eq!(draft, (StatusCode::OK, json!({"text":"Ан","final":false})));
        let finish = post_json(&api, json!({"op":"finish","session":token})).await;
        assert_eq!(finish, (StatusCode::OK, json!({"text":"Анна","final":true})));
        assert!(tokio::time::timeout(Duration::from_secs(1), levels.next()).await.unwrap().is_none());
        assert_eq!(post_json(&api, json!({"op":"meter","session":token})).await.0, STALE.0);
        assert!(record::in_use().is_none());

        let (_, reply) = post_json(&api, start.clone()).await;
        let failed = post_json(&api, json!({"op":"draft","session":reply["session"]})).await;
        assert_eq!(failed, (MODEL.0, json!({"error":"dictation_asr"})));
        assert!(record::in_use().is_none());

        let (_, reply) = post_json(&api, start.clone()).await;
        let (cancel, finish) = tokio::join!(
            post_json(&api, json!({"op":"cancel","session":reply["session"]})),
            post_json(&api, json!({"op":"finish","session":reply["session"]})),
        );
        assert!(matches!((cancel.0, finish.0),
            (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)));
        if cancel.0 == StatusCode::OK {
            assert_eq!(cancel.1, json!({"ok":true}));
        }
        assert!(record::in_use().is_none());
        let (_, cancel_session) = post_json(&api, start.clone()).await;
        let cancelled = post_json(&api, json!({"op":"cancel","session":cancel_session["session"]})).await;
        assert_eq!(cancelled, (StatusCode::OK, json!({"ok":true})));
        assert!(record::in_use().is_none());
        assert_eq!(post_json(&api, start).await.0, StatusCode::OK);
        sessions.active.lock().unwrap().as_mut().unwrap().last -= IDLE;
        tokio::time::timeout(Duration::from_secs(3), async {
            while record::in_use().is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        assert!(sessions.active.lock().unwrap().is_none());
        // Reuse this private recorder lease test rather than racing a second
        // global synthetic microphone in the test runner.
        let (code, reply) = post_json(&api, json!({
            "op":"start","lang":"ru","engine":"tinyasr","names":["Анна Мария"]
        })).await;
        let id = &reply["session"];
        assert_eq!(code, StatusCode::OK);
        assert_eq!(reply, json!({"session":id,"stream":true,"meter":true}));
        let draft = json!({"op":"draft","session":id});
        assert_eq!(send(&api, draft.clone(), OTHER, Some(ORIGIN), false).await.0, FORBIDDEN.0);
        assert_eq!(send(&api, draft.clone(), WINDOW, Some(ORIGIN), true).await.0, FORBIDDEN.0);
        for _ in 0..2 {
            assert_eq!(post_json(&api, draft.clone()).await, (StatusCode::OK, json!({
                "text":"Это Анна Мария", "committed":"Это", "open":" Анна", "tail":" Мария", "final":false
            })));
        }
        assert_eq!(post_json(&api, json!({"op":"finish","session":id})).await,
            (StatusCode::OK, json!({"text":"Это Анна Мария!", "final":true})));
        assert_eq!(post_json(&api, draft).await.0, STALE.0);
        assert!(record::in_use().is_none());
        assert!(state.jobs.list(None).await.is_empty());
        assert_eq!(std::fs::read_dir(&state.workspace).unwrap().count(), 0);
        assert!(!state.voices_dir.exists());
        loop {
            match events.try_recv() {
                Ok(message) => {
                    assert!(!message.contains(WINDOW) && !message.contains(OTHER));
                    assert!(!message.contains(token.as_str().unwrap()));
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(error) => panic!("{error}"),
            }
        }
    }
}
