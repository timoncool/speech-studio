use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{rejection::JsonRejection, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use crate::AppState;

mod transport;
use transport::Recipient;

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Translate { lang: String, duration_s: f64 },
    Punctuate,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    provider: String,
    text: String,
    operation: Operation,
}

impl Input {
    fn validate(&self, text: &str) -> Result<(), String> {
        match &self.operation {
            Operation::Translate { lang, .. } => super::validate_text(lang, text),
            Operation::Punctuate => super::validate_content(text),
        }
    }

    fn prompt(&self) -> Result<Value, &'static str> {
        self.validate(&self.text).map_err(|_| "invalid_text")?;
        let instruction = match &self.operation {
            Operation::Translate { lang, duration_s } => {
                if lang == "auto" {
                    return Err("invalid_language");
                }
                if !duration_s.is_finite() || *duration_s <= 0.0 {
                    return Err("invalid_duration");
                }
                format!("Translate into {lang} for a spoken duration of {duration_s} seconds.")
            }
            Operation::Punctuate => "Correct punctuation only. Preserve all words, case and order.".into(),
        };
        Ok(json!([
            {"role":"system","content":format!("{instruction} Return only the resulting text.")},
            {"role":"user","content":self.text}
        ]))
    }

    fn draft(&self, text: String) -> Result<Value, &'static str> {
        self.validate(&text).map_err(|_| "invalid_draft")?;
        if self.operation == Operation::Punctuate {
            let separator = |c: char| c.is_whitespace() || ".,!?;:…¡¿«»“”\"()。！？、，；：".contains(c);
            let words = |s: &str| s.split(separator).filter(|part| !part.is_empty()).map(str::to_owned).collect::<Vec<_>>();
            if words(&self.text) != words(&text) {
                return Err("words_changed");
            }
        }
        Ok(json!({"draft":text}))
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Prepare { input: Input },
    Confirm { token: String, input: Input },
    Cancel { token: String },
}

struct Approval {
    token: String,
    expires: Instant,
    pending: Option<(Input, Recipient)>,
    lifetime: watch::Sender<()>,
}

#[derive(Clone)]
pub(crate) struct Suggestions {
    entries: Arc<Mutex<HashMap<String, Approval>>>,
    server_key: fn(&str) -> Option<String>,
}

impl Default for Suggestions {
    fn default() -> Self {
        Self {
            entries: Default::default(),
            server_key: crate::platform::credentials::local_server_key_for,
        }
    }
}

struct Flight<'a> {
    sessions: &'a Suggestions,
    owner: &'a str,
    token: &'a str,
}

impl Flight<'_> {
    fn remove(&self) -> bool {
        let mut entries = self.sessions.entries.lock().expect("suggestions");
        if entries.get(self.owner).is_some_and(|entry| entry.token == self.token) {
            entries.remove(self.owner);
            return true;
        }
        false
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.remove();
    }
}

pub(in crate::voices) type Failure = (StatusCode, &'static str);
const STALE: Failure = (StatusCode::CONFLICT, "suggestion_expired");

impl Suggestions {
    pub(in crate::voices) fn revoke(&self, owner: &str, token: &str) {
        // Dropping the matching flight also signals an in-progress send.
        drop(Flight { sessions: self, owner, token });
    }

    pub(in crate::voices) async fn run(&self, state: &AppState, owner: &str, request: Request) -> Result<Value, Failure> {
        match request {
            Request::Prepare { input } => {
                let mut entries = self.entries.lock().expect("suggestions");
                entries.remove(owner);
                entries.retain(|_, entry| entry.expires > Instant::now());
                if entries.len() >= 128 {
                    return Err((StatusCode::TOO_MANY_REQUESTS, "suggestions_busy"));
                }
                input.prompt().map_err(|code| (StatusCode::BAD_REQUEST, code))?;
                let recipient = Recipient::resolve(state, &input.provider)
                    .map_err(|code| (StatusCode::CONFLICT, code))?;
                let token = Uuid::new_v4().to_string();
                let reply = json!({"token":token,"recipient":recipient});
                entries.insert(owner.into(), Approval {
                    token, expires: Instant::now() + Duration::from_secs(300),
                    pending: Some((input, recipient)), lifetime: watch::channel(()).0,
                });
                Ok(reply)
            }
            Request::Cancel { token } => {
                let flight = Flight { sessions: self, owner, token: &token };
                flight.remove().then(|| json!({"cancelled":true})).ok_or(STALE)
            }
            Request::Confirm { token, input } => {
                let (expected, recipient, mut cancelled) = {
                    let mut entries = self.entries.lock().expect("suggestions");
                    let entry = entries.get_mut(owner)
                        .filter(|entry| entry.token == token && entry.expires > Instant::now()).ok_or(STALE)?;
                    let (expected, recipient) = entry.pending.take().ok_or(STALE)?;
                    (expected, recipient, entry.lifetime.subscribe())
                };
                let flight = Flight { sessions: self, owner, token: &token };
                if input != expected {
                    return Err(STALE);
                }
                let messages = input.prompt().map_err(|code| (StatusCode::BAD_REQUEST, code))?;
                let result = tokio::select! {
                    biased;
                    _ = cancelled.changed() => return Err(STALE),
                    result = recipient.send(state, messages, self.server_key) => result,
                };
                if !flight.remove() || Recipient::resolve(state, &input.provider).as_ref() != Ok(&recipient) {
                    return Err(STALE);
                }
                result.and_then(|text| input.draft(text)).map_err(|code| (StatusCode::BAD_GATEWAY, code))
            }
        }
    }
}

pub(crate) async fn suggest(
    State(state): State<AppState>, Extension(sessions): Extension<Suggestions>,
    body: Result<Json<Request>, JsonRejection>,
) -> Response {
    let owner = crate::app::current_actor();
    let result = match body {
        _ if !owner.starts_with("window:") => Err((StatusCode::FORBIDDEN, "transfer_window_only")),
        Ok(Json(request)) => sessions.run(&state, &owner, request).await,
        Err(_) => Err((StatusCode::BAD_REQUEST, "invalid_suggestion")),
    };
    let response = match result {
        Ok(value) => Json(value).into_response(),
        Err((status, code)) => (status, Json(json!({"error":code,"detail":code}))).into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::post, Router};
    use tokio::sync::mpsc;
    use futures_util::StreamExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn direct_agent_cannot_prepare_even_with_window_header() {
        let root = tempfile::tempdir().unwrap();
        let router = crate::build_router(AppState::new(root.path()));
        for forged in [false, true] {
            let mut request = axum::http::Request::post("/voices/transfer/suggest")
                .header("host", "localhost").header("origin", "http://localhost")
                .header("content-type", "application/json").header("x-speech-agent", "1");
            if forged {
                request = request.header("x-speech-window", "main");
            }
            let response = router.clone().oneshot(request.body(Body::from("{}")).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }

    fn input() -> Value {
        json!({"operation":{"translate":{"lang":"ru","duration_s":2.5}},"provider":"server","text":"Hello world"})
    }

    fn prepare(input: Value) -> Request {
        serde_json::from_value(json!({"action":"prepare","input":input})).unwrap()
    }

    fn confirm(reply: &Value, input: Value) -> Request {
        serde_json::from_value(json!({"action":"confirm","token":reply["token"],"input":input})).unwrap()
    }

    #[test]
    fn punctuation_preserves_word_boundaries_and_rejects_private_fields() {
        let mut value = input();
        value["operation"] = json!("punctuate");
        let Request::Prepare { input } = prepare(value.clone()) else { unreachable!() };
        assert_eq!(input.draft("Hello, world!".into()).unwrap(), json!({"draft":"Hello, world!"}));
        for changed in ["Hello there", "Helloworld", "He llo world", "world Hello", "Hello world 1"] {
            assert_eq!(input.draft(changed.into()), Err("words_changed"));
        }
        for key in ["name", "source", "path", "embedding", "audio", "url"] {
            let mut extra = value.clone();
            extra[key] = json!("PRIVATE");
            assert!(serde_json::from_value::<Input>(extra).is_err());
        }
    }

    #[tokio::test]
    async fn exact_consent_and_single_send_with_cancellable_body() {
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        state.models_root = root.path().join("PRIVATE-models");
        std::fs::create_dir(&state.models_root).unwrap();
        let settings = state.models_root.join("active.json");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let configure = |url: &str| {
            let profile = json!({"llm_provider":"agent","srv_url":url,"srv_llm":"test","or_llm":"other"});
            std::fs::write(&settings, profile.to_string()).unwrap();
        };
        configure(&address);
        let (sent, mut calls) = mpsc::unbounded_channel();
        let mock = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                let (reply, response) = tokio::sync::oneshot::channel::<Response>();
                sent.send((body, reply)).unwrap();
                response.await.unwrap()
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let sessions = Suggestions { server_key: |_| None, ..Default::default() };
        let run = |request| sessions.run(&state, "window:one", request);
        let cancel = |reply: &Value| Request::Cancel { token: reply["token"].as_str().unwrap().into() };
        let review = run(prepare(input())).await.unwrap();
        assert_eq!(review["recipient"], json!({"provider":"server","model":"test","address":address}));
        assert_eq!(sessions.run(&state, "window:two", confirm(&review, input())).await, Err(STALE));
        run(cancel(&review)).await.unwrap();
        assert_eq!(run(confirm(&review, input())).await, Err(STALE));
        for key in ["text", "provider", "operation"] {
            let review = run(prepare(input())).await.unwrap();
            let mut changed = input();
            changed[key] = json!(match key { "operation" => "punctuate", "provider" => "openrouter", _ => "Hello world " });
            assert_eq!(run(confirm(&review, changed)).await, Err(STALE));
            assert_eq!(run(confirm(&review, input())).await, Err(STALE));
        }
        let review = run(prepare(input())).await.unwrap();
        configure(&format!("{address}/other"));
        assert_eq!(run(confirm(&review, input())).await, Err(STALE));
        configure(&address);
        assert!(calls.try_recv().is_err());

        for mode in ["success", "redirect", "cancel", "edit"] {
            let review = run(prepare(input())).await.unwrap();
            let pending = run(confirm(&review, input()));
            tokio::pin!(pending);
            let (body, reply) = tokio::select! {
                result = &mut pending => panic!("early result: {result:?}"),
                call = calls.recv() => call.unwrap(),
            };
            assert_eq!(body, json!({"model":"test","messages":[
                {"role":"system","content":"Translate into ru for a spoken duration of 2.5 seconds. Return only the resulting text."},
                {"role":"user","content":"Hello world"}
            ]}));
            assert_eq!(run(confirm(&review, input())).await, Err(STALE));
            let answer = json!({"choices":[{"message":{"content":"Привет!"}}]});
            let expected = match mode {
                "success" => {
                    reply.send(Json(answer).into_response()).unwrap();
                    Ok(json!({"draft":"Привет!"}))
                }
                "redirect" => {
                    reply.send((StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, "/v1/chat/completions")],
                        "C:/PRIVATE/source.wav").into_response()).unwrap();
                    Err((StatusCode::BAD_GATEWAY, "provider_rejected"))
                }
                _ => {
                    let (late, wait) = tokio::sync::oneshot::channel::<String>();
                    let stream = futures_util::stream::once(async { Ok::<_, std::io::Error>(String::from(" ")) })
                        .chain(futures_util::stream::once(async move { Ok::<_, std::io::Error>(wait.await.unwrap()) }));
                    reply.send(Response::new(Body::from_stream(stream))).unwrap();
                    assert!(tokio::time::timeout(Duration::from_millis(50), &mut pending).await.is_err());
                    if mode == "cancel" {
                        run(cancel(&review)).await.unwrap();
                    } else {
                        run(prepare(input())).await.unwrap();
                    }
                    let result = tokio::time::timeout(Duration::from_secs(2), &mut pending).await.unwrap();
                    let _disconnected_or_late = late.send(answer.to_string());
                    assert_eq!(result, Err(STALE));
                    continue;
                }
            };
            assert_eq!(tokio::time::timeout(Duration::from_secs(2), pending).await.unwrap(), expected);
            assert_eq!(run(confirm(&review, input())).await, Err(STALE));
        }
        assert!(calls.try_recv().is_err());
        server.abort();
    }
}
