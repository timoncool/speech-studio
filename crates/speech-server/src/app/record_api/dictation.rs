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

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Start {
        device: Option<String>,
        lang: String,
        engine: Option<String>,
        #[serde(default)]
        names: Vec<String>,
    },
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
const MODEL: Failure = (StatusCode::SERVICE_UNAVAILABLE, "dictation_asr");

type Recognize = Arc<dyn Fn(&[f32], u32) -> Result<String, Failure> + Send + Sync>;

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

type Open = dyn Fn(&AppState, Option<String>, String, &str, Vec<String>) -> Result<(record::Dictation, Recognize), Failure> + Send + Sync;

#[derive(Clone)]
pub(in crate::app) struct Sessions {
    active: Arc<Mutex<Option<Session>>>,
    open: Arc<Open>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            active: Arc::default(),
            open: Arc::new(|state, device, lang, engine, names| {
                let recognize = local(state, lang, engine, names)?;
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
    let result = async {
        let actor = owner(request.headers())?;
        let bytes = axum::body::to_bytes(request.into_body(), 8192).await.map_err(|_| INVALID)?;
        let action: Action = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let workspace = state.workspace.clone();
        let start = matches!(action, Action::Start { .. });
        let worker = sessions.clone();
        let value = tokio::task::spawn_blocking(move || worker.apply(&state, actor, action))
            .await.map_err(|_| CAPTURE)??;
        if start {
            say_api::guard_mic(workspace);
        }
        Ok::<_, Failure>(value)
    }.await;
    let response = match result {
        Ok(value) => Json(value).into_response(),
        Err((status, code)) => (status, Json(json!({"error":code}))).into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}

impl Sessions {
    fn apply(&self, state: &AppState, actor: String, action: Action) -> Result<Value, Failure> {
        let mut slot = self.active.lock().map_err(|_| CAPTURE)?;
        let token = match &action {
            Action::Start { device, lang, engine, names } => {
                let engine = engine.as_deref().unwrap_or("");
                if !matches!(engine, "" | "parakeet" | "nemotron" | "whisper" | "tinyasr")
                    || !(lang == "auto" || (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase()))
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
                let (recording, recognize) = (self.open)(state, device.clone(), lang.clone(), engine, names.clone())?;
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
                return Ok(json!({"session":token}));
            }
            Action::Draft { session } | Action::Finish { session } | Action::Cancel { session } => session,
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
        if matches!(action, Action::Draft { .. }) {
            if current.drafting {
                return Err(BUSY);
            }
            current.drafting = true;
            current.last = Instant::now();
            let snapshot = current.recording.draft().map_err(|_| CAPTURE);
            let recognize = current.recognize.clone();
            drop(slot);
            let result = snapshot.and_then(|(samples, rate)| recognize(&samples, rate));
            let mut slot = self.active.lock().map_err(|_| CAPTURE)?;
            let current = slot.as_mut().filter(|s| s.token == *token).ok_or(STALE)?;
            if current.expired() || result.is_err() {
                slot.take();
                return Err(result.err().unwrap_or(STALE));
            }
            current.drafting = false;
            return Ok(json!({"text":result?, "final":false}));
        }
        let mut current = slot.take().ok_or(STALE)?;
        let path = current.recording.stop().map_err(|_| CAPTURE)?;
        drop(slot);
        if matches!(action, Action::Cancel { .. }) {
            return Ok(json!({"ok":true}));
        }
        let (samples, rate) = wavio::read_mono_f32(&path).map_err(|_| CAPTURE)?;
        drop(current.recording);
        let text = (current.recognize)(&samples, rate)?;
        Ok(json!({"text":text, "final":true}))
    }
}

fn local(state: &AppState, lang: String, engine: &str, names: Vec<String>) -> Result<Recognize, Failure> {
    let repo = &state.repo_root;
    let root = &state.models_root;
    let selection = models::try_load_selection(root).map_err(|_| MODEL)?;
    let choice = app::asr::choice_of(repo, root, &lang, "", engine).map_err(|_| MODEL)?;
    let whisper = matches!(choice, models::AsrChoice::CrisperWhisper { .. });
    if whisper && matches!(engine, "parakeet" | "nemotron") {
        return Err(MODEL);
    }
    let selected = if whisper { "whisper" } else { engine };
    if !app::asr::missing_parts(repo, root, selected).is_empty() {
        return Err(MODEL);
    }
    let root = root.clone();
    Ok(Arc::new(move |samples, rate| {
        if samples.is_empty() {
            return Ok(String::new());
        }
        if models::try_load_selection(&root).map_err(|_| MODEL)? != selection {
            return Err(MODEL);
        }
        let work = tempfile::tempdir().map_err(|_| CAPTURE)?;
        let wav = work.path().join("mono.wav");
        wavio::write_mono_f32(&wav, &wavio::to_16k(samples, rate), 16000).map_err(|_| CAPTURE)?;
        let prompt = (!names.is_empty() && whisper).then(|| names.join(", "));
        let mut asr = crate::engines::asr::build_engine(&choice, prompt).map_err(|_| MODEL)?;
        let segments = asr.transcribe(&wav, &lang).map_err(|_| MODEL)?;
        let text = dub_asr::join_text(segments.iter().map(|s| s.text.as_str()));
        // Only Whisper accepts a prompt. Preserve the supplied spelling on complete word matches for every engine.
        let mut out = String::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let found = names.iter().filter_map(|name| {
                let end = rest.char_indices().nth(name.chars().count()).map_or(rest.len(), |(i, _)| i);
                (rest[..end].to_lowercase() == name.to_lowercase()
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
        Ok(out)
    }))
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
    async fn window_lease_is_private_and_finish_waits_for_the_last_syllable() {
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
                move |_, device, lang, engine, names| {
                    assert_eq!(device.as_deref(), Some("Mic"));
                    assert_eq!(engine, "whisper");
                    assert_eq!(lang, "ru");
                    assert_eq!(names, ["Анна"]);
                    let call = opens.fetch_add(1, Ordering::SeqCst);
                    let reads = reads.clone();
                    let recording = record::Dictation::synthetic(
                        vec![0.5, 0.0, 0.0, 0.25], vec![-0.5, -0.25], Duration::from_millis(230),
                    ).map_err(|_| BUSY)?;
                    Ok((recording, Arc::new(move |pcm, rate| {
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
                    })))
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
        assert_eq!(reply, json!({"session":token}));
        assert_eq!(send(&api, start.clone(), OTHER, Some(ORIGIN), false).await.0, BUSY.0);
        for op in ["draft", "finish", "cancel"] {
            let action = json!({"op":op,"session":token});
            for (window, origin, agent) in denied {
                assert_eq!(send(&api, action.clone(), window, origin, agent).await.0, FORBIDDEN.0);
            }
            assert_eq!(send(&api, action, OTHER, Some(ORIGIN), false).await.0, FORBIDDEN.0);
            assert_eq!(post_json(&api, json!({"op":op,"session":"wrong"})).await.0, STALE.0);
        }
        assert_eq!(opens.load(Ordering::SeqCst), 2);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert!(record::stop().is_err());
        assert!(record::stop_only(&state.workspace.join(".mic-test.wav")).is_err());
        let draft = post_json(&api, json!({"op":"draft","session":token})).await;
        assert_eq!(draft, (StatusCode::OK, json!({"text":"Ан","final":false})));
        let finish = post_json(&api, json!({"op":"finish","session":token})).await;
        assert_eq!(finish, (StatusCode::OK, json!({"text":"Анна","final":true})));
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
