//! HTTP/SSE adapters for the Assistant panel.

use super::chat::{agent_conversation, assistant, conversation, Assistant, ChatBody, Paths};
use super::{endpoints, tools};
use crate::engines::models::{openrouter_key, try_load_selection};
use crate::integrations::chat::Client;
use crate::integrations::openrouter::{catalog, CachedCatalog};
use crate::platform::credentials::local_server_key_for;
use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::Path;
use tokio::sync::mpsc;

const PREFERRED: &[&str] = &[
    "anthropic/claude-haiku-5.5",
    "google/gemini-3.8-flash",
    "anthropic/claude-sonnet-5.5",
];

/// POST /chat: a message of the Assistant panel, answered as a stream of events.
pub async fn chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    chat_with(st, body, openrouter_key, local_server_key_for)
}

fn assistant_changed() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "assistant_changed", "detail": t!("assistant-changed") })),
    )
        .into_response()
}

fn chat_with(
    st: AppState,
    body: ChatBody,
    cloud_key: fn() -> Option<String>,
    server_key: impl FnOnce(&str) -> Option<String>,
) -> Response {
    if body.messages.iter().all(|m| m.content.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "chat_empty", "detail": t!("chat-empty") })),
        )
            .into_response();
    }
    let Ok(selection) = try_load_selection(&st.models_root) else {
        return assistant_changed();
    };
    let Some(responder) = assistant(&selection) else {
        return assistant_changed();
    };
    let no_model = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "no_model", "detail": t!("chat-no-model") })),
        )
            .into_response()
    };
    if matches!(responder, Assistant::Server { .. })
        && body.model.trim().is_empty()
        && matches!(body.assistant.as_deref(), None | Some("server"))
    {
        return no_model();
    }
    if !responder.matches(&body) {
        return assistant_changed();
    }
    let (events, received) = mpsc::channel::<Value>(256);
    let client = match responder {
        Assistant::Agent => {
            tokio::spawn(agent_conversation(body, events));
            return event_stream(received);
        }
        Assistant::OpenRouter => {
            let Some(key) = cloud_key() else {
                return (
                    StatusCode::PRECONDITION_FAILED,
                    Json(json!({ "error": "no_key", "detail": t!("cloud-no-key", provider = "OpenRouter") })),
                )
                    .into_response();
            };
            if body.model.trim().is_empty() {
                return no_model();
            }
            Client::new(key)
        }
        Assistant::Server { url, .. } => Client::server(&url, server_key(&url)),
    };
    tokio::spawn(conversation(
        Paths { repo_root: st.repo_root, models_root: st.models_root },
        body,
        client,
        events,
    ));
    event_stream(received)
}

fn event_stream(received: mpsc::Receiver<Value>) -> Response {
    let stream = tokio_stream::wrappers::ReceiverStream::new(received)
        .map(|event| Ok::<Event, Infallible>(Event::default().data(event.to_string())));
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

/// GET /chat/models: who answers, and either agent availability or that provider's models.
pub async fn models(State(st): State<AppState>) -> Response {
    models_with(st, catalog, || openrouter_key().is_some(), local_server_key_for).await
}

async fn models_with(
    st: AppState,
    load_catalog: fn(&Path) -> Result<CachedCatalog, String>,
    has_key: fn() -> bool,
    server_key: impl FnOnce(&str) -> Option<String> + Send + 'static,
) -> Response {
    let Ok(selection) = try_load_selection(&st.models_root) else {
        return assistant_changed();
    };
    let Some(responder) = assistant(&selection) else {
        return assistant_changed();
    };
    if let Assistant::Agent = responder {
        return Json(json!({
            "assistant": responder.name(),
            "models": [],
            "default": null,
            "has_key": false,
            "agent_connected": tools::agent_present(),
            "agent_polling": tools::assistant::agent_polling(),
        }))
        .into_response();
    }
    if let Assistant::Server { url, id } = responder {
        let listed = tokio::task::spawn_blocking(move || {
            let key = server_key(&url);
            let has_key = key.is_some();
            endpoints::list_server_models(&url, key).map(|models| (models, has_key))
        })
        .await;
        let Ok(Ok((models, has_key))) = listed else {
            let detail = t!("llm-server-no-answer", base = "/v1/models", reason = "502 Bad Gateway");
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": "server_unreachable", "detail": detail }))).into_response();
        };
        let default = selection.get("assistant_server_model").and_then(Value::as_str)
            .filter(|chosen| !chosen.trim().is_empty() && models.iter().any(|model| model == chosen));
        let list: Vec<_> = models.iter().map(|model| json!({ "id": model, "name": model })).collect();
        return Json(json!({
            "assistant": "server", "server_id": id, "models": list, "default": default, "has_key": has_key
        }))
        .into_response();
    }
    let models_root = st.models_root.clone();
    let listed = tokio::task::spawn_blocking(move || load_catalog(&models_root)).await;
    let cached = match listed {
        Ok(Ok(cached)) => cached,
        Ok(Err(e)) => return (StatusCode::BAD_GATEWAY, Json(json!({ "error": "catalog", "detail": e }))).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let usable: Vec<_> = cached
        .models
        .iter()
        .filter(|m| {
            m.output_modalities.iter().any(|o| o == "text")
                && m.supported_parameters.iter().any(|p| p == "tools")
                && !m.id.ends_with(":batch")
        })
        .collect();
    let chosen = selection
        .get("assistant_model")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|id| usable.iter().any(|m| &m.id == id));
    let default = chosen
        .or_else(|| {
            PREFERRED
                .iter()
                .find(|id| usable.iter().any(|m| m.id == **id))
                .map(|id| id.to_string())
        })
        .or_else(|| usable.first().map(|m| m.id.clone()));
    let list: Vec<Value> = usable
        .iter()
        .map(|m| json!({ "id": m.id, "name": m.name, "pricing": m.pricing }))
        .collect();
    Json(json!({ "models": list, "default": default, "assistant": responder.name(), "has_key": has_key() })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::{get, post}, Router};
    use dub_llm::test_http::{body_json, serve, Reply};
    use tower::ServiceExt;

    fn configured(selection: Value) -> (tempfile::TempDir, AppState) {
        let root = tempfile::tempdir().unwrap();
        let mut st = AppState::new(root.path());
        st.models_root = root.path().join("test-models");
        std::fs::create_dir(&st.models_root).unwrap();
        std::fs::write(st.models_root.join("active.json"), selection.to_string()).unwrap();
        (root, st)
    }

    async fn response_json(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get_models(selection: Value, load_catalog: fn(&Path) -> Result<CachedCatalog, String>, has_key: fn() -> bool) -> (StatusCode, Value) {
        let (_root, st) = configured(selection);
        let app = Router::new()
            .route("/chat/models", get(move |State(st)| models_with(st, load_catalog, has_key, |_| panic!("unexpected server key lookup"))))
            .with_state(st);
        let request = Request::get("/chat/models").body(Body::empty()).unwrap();
        let response = app.oneshot(request).await.unwrap();
        response_json(response).await
    }

    async fn server_models(st: AppState, key: impl FnOnce(&str) -> Option<String> + Send + 'static) -> (StatusCode, Value) {
        let response = models_with(
            st,
            |_| panic!("server requested OpenRouter catalog"),
            || panic!("server checked OpenRouter key"),
            key,
        ).await;
        response_json(response).await
    }

    fn server_request(id: &Value) -> ChatBody {
        serde_json::from_value(json!({
            "assistant":"server", "server_id":id, "model":"chat",
            "messages":[{"role":"user", "content":"private history A"}],
            "url":"http://invalid.invalid", "srv_url":"http://invalid.invalid"
        })).unwrap()
    }

    #[tokio::test]
    async fn server_catalog() {
        let server = serve(vec![
            Reply::json(200, r#"{"data":[{"id":"director"},{"id":"cloud"}]}"#),
            Reply::json(200, r#"{"data":[]}"#),
            Reply::json(401, r#"{"error":"private response"}"#),
            Reply::json(200, r#"{"unexpected":"private response"}"#),
        ]);
        let (_root, st) = configured(json!({
            "assistant":"server", "srv_url":format!("{}/private-path/v1/", server.base()),
            "assistant_server_model":"missing", "assistant_model":"cloud", "srv_llm":"director"
        }));
        for expected in [json!([{"id":"director","name":"director"},{"id":"cloud","name":"cloud"}]), json!([])] {
            let (status, response) = server_models(st.clone(), |_| None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(response["assistant"], "server");
            assert_eq!(response["has_key"], false);
            assert_eq!(response["models"], expected);
            assert_eq!(response["default"], Value::Null);
            assert!(!response["server_id"].as_str().unwrap().is_empty());
            assert!(!response.to_string().contains("private"));
        }
        for _ in 0..2 {
            let (status, response) = server_models(st.clone(), |_| None).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            assert_eq!(response["error"], "server_unreachable");
            assert!(!response["detail"].as_str().unwrap().is_empty());
            assert!(!response.to_string().contains("private"));
        }
        assert_eq!(server.count(), 4);
        for index in 0..4 {
            let request = server.request(index);
            assert!(request.starts_with("GET /private-path/v1/models "));
            assert!(!request.to_ascii_lowercase().contains("authorization:"));
        }
    }

    #[tokio::test]
    async fn changed_server_blocks_history() {
        let a = serve(vec![Reply::json(200, r#"{"data":[{"id":"chat"}]}"#)]);
        let b = serve(vec![Reply::json(200, r#"{"data":[{"id":"chat"}]}"#)]);
        let mut selection = json!({"assistant":"server","srv_url":format!("{}/v1/", a.base()),"assistant_server_model":"chat"});
        let (_root, st) = configured(selection.clone());
        let key_for = {
            let saved = a.base();
            move |url: &str| (dub_llm::server_base(url) == saved).then(|| "scoped-key-a".to_string())
        };
        let (status, listed) = server_models(st.clone(), key_for.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["default"], "chat");
        assert_eq!(listed["has_key"], true);
        assert!(!listed.to_string().contains("scoped-key-a"));
        assert!(!listed.to_string().contains(&a.base()));
        assert!(a.request(0).to_ascii_lowercase().contains("authorization: bearer scoped-key-a"));
        selection["srv_url"] = json!(b.base());
        std::fs::write(st.models_root.join("active.json"), selection.to_string()).unwrap();
        let response = chat_with(st.clone(), server_request(&listed["server_id"]), || panic!("cloud lookup"), key_for.clone());
        let (status, error) = response_json(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"], "assistant_changed");
        assert_eq!(a.count(), 1);
        assert_eq!(b.count(), 0);

        let (status, other) = server_models(st, key_for).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(other["server_id"], listed["server_id"]);
        assert_eq!(other["has_key"], false);
        assert_eq!(b.count(), 1);
        assert!(!b.request(0).to_ascii_lowercase().contains("authorization:"));
        assert!(!b.request(0).contains("private history A"));
    }

    #[tokio::test]
    async fn server_requires_catalog_id_before_key_lookup() {
        let (_root, st) = configured(json!({"assistant":"server"}));
        for explicit_assistant in [true, false] {
            for id in [None, Some(Value::Null), Some(json!("")), Some(json!(" ")), Some(json!("stale"))] {
                let mut request = json!({"model":"chat", "messages":[{"role":"user","content":"test"}]});
                if explicit_assistant {
                    request["assistant"] = json!("server");
                }
                if let Some(id) = id {
                    request["server_id"] = id;
                }
                let response = chat_with(
                    st.clone(),
                    serde_json::from_value(request).unwrap(),
                    || panic!("unexpected cloud key lookup"),
                    |_| panic!("server key lookup before recipient confirmation"),
                );
                let (status, error) = response_json(response).await;
                assert_eq!(status, StatusCode::CONFLICT);
                assert_eq!(error, json!({"error":"assistant_changed","detail":t!("assistant-changed")}));
            }
        }
    }

    #[tokio::test]
    async fn assistant_guard() {
        let (_root, st) = configured(json!({"assistant":"server","assistant_model":"cloud","srv_llm":"director"}));
        let post = |body| chat_with(st.clone(), body, || panic!("cloud lookup"), |_| panic!("server lookup"));
        let mut request = server_request(&Value::Null);
        request.model.clear();
        let (status, error) = response_json(post(request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "no_model");
        for (saved, expected) in [
            ("server", "openrouter"), ("server", "unknown"), ("agent", "server"),
            ("openrouter", "server"), ("unknown", "unknown"),
        ] {
            std::fs::write(st.models_root.join("active.json"), json!({"assistant":saved}).to_string()).unwrap();
            let mut request = server_request(&Value::Null);
            request.assistant = Some(expected.into());
            let (status, error) = response_json(post(request)).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(error, json!({"error":"assistant_changed","detail":t!("assistant-changed")}));
        }
        for bad in [r#"{"assistant":"server","srv_url":"http://name:secret@localhost"}"#, r#"{"assistant":"server""#] {
            std::fs::write(st.models_root.join("active.json"), bad).unwrap();
            let mut request = server_request(&Value::Null);
            request.assistant = None;
            let (status, error) = response_json(post(request)).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(!error.to_string().contains("secret"));
        }
    }

    #[tokio::test]
    async fn pinned_server_chat() {
        let server = serve(vec![
            Reply::json(200, r#"{"data":[{"id":"chat"}]}"#),
            Reply::bytes(200, "text/event-stream",
                b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}],\"usage\":{\"cost\":4}}\n\ndata: [DONE]\n\n".to_vec()),
        ]);
        let other = serve(vec![Reply::json(400, "{}")]);
        let mut selection = json!({
            "assistant":"server", "srv_url":server.base(), "srv_llm":"director", "assistant_model":"cloud"
        });
        let (root, st) = configured(selection.clone());
        let (_, listed) = server_models(st.clone(), |_| None).await;
        selection["srv_url"] = json!(format!("{}/v1/", server.base()));
        let settings = st.models_root.join("active.json");
        std::fs::write(&settings, selection.to_string()).unwrap();
        let response = chat_with(st, server_request(&listed["server_id"]), || panic!("cloud lookup"), |url| {
            assert_eq!(dub_llm::server_base(url), server.base());
            selection["srv_url"] = json!(other.base());
            std::fs::write(settings, selection.to_string()).unwrap();
            Some("scoped-key".into())
        });
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let events: Vec<Value> = std::str::from_utf8(&bytes).unwrap().lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap()).collect();
        assert_eq!(events, [json!({"type":"text","text":"Hi"}),json!({"type":"done","cost":0.0})]);
        assert!(crate::app::spending::spent(root.path()).is_empty());
        assert_eq!(other.count(), 0);
        assert_eq!(server.count(), 2);
        let request = server.request(1);
        assert!(request.starts_with("POST /v1/chat/completions "));
        assert!(request.to_ascii_lowercase().contains("authorization: bearer scoped-key"));
        let sent = body_json(&request);
        assert_eq!(sent["model"], "chat");
        assert_eq!(sent["messages"][1]["content"], "private history A");
        assert!(!sent.to_string().contains("scoped-key"));
    }

    #[tokio::test]
    async fn agent_models_skip_both_catalog_and_key_without_cache() {
        tools::seen("tools/list");
        let (status, body) = get_models(
            json!({"assistant":"agent"}),
            |_| panic!("agent requested the OpenRouter catalog"),
            || panic!("agent read the OpenRouter key"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({
            "assistant": "agent", "models": [], "default": null, "has_key": false,
            "agent_connected": true, "agent_polling": false
        }));
    }

    #[tokio::test]
    async fn openrouter_models_filter_and_prefer_usable_choices() {
        fn listing() -> CachedCatalog {
            let model = |id: &str, output: &str, parameter: &str| json!({
                "id": id, "name": id, "context_length": 8192,
                "architecture": {"input_modalities": ["text"], "output_modalities": [output]},
                "supported_parameters": [parameter],
                "pricing": {"prompt":"0.000001","completion":"0.000002"}
            });
            let data = json!({"data": [
                model("a/image", "image", "tools"),
                model("a/plain", "text", "temperature"),
                model("a/text:batch", "text", "tools"),
                model("a/text", "text", "tools"),
                model(PREFERRED[1], "text", "tools"),
                model(PREFERRED[0], "text", "tools")
            ]});
            let models = dub_llm::openrouter::CapabilityCatalog::parse(&data.to_string()).unwrap().models;
            CachedCatalog { refreshed_at: 1, models }
        }

        let parsed = listing();
        let usable = ["a/text", PREFERRED[0], PREFERRED[1]];
        let expected: Vec<_> = parsed.models.iter().map(|model| model.id.as_str()).filter(|id| usable.contains(id)).collect();
        assert_eq!(expected.len(), usable.len());
        let (status, body) = get_models(json!({"assistant":"openrouter","assistant_model":"a/text"}), |_| Ok(listing()), || true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["assistant"], "openrouter");
        assert_eq!(body["has_key"], true);
        assert_eq!(body["default"], "a/text");
        let ids: Vec<_> = body["models"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect();
        assert_eq!(ids, expected);
        for model in body["models"].as_array().unwrap() {
            assert_eq!(model["pricing"]["prompt"], "0.000001");
            assert_eq!(model["pricing"]["completion"], "0.000002");
        }

        let (status, body) = get_models(
            json!({"assistant_model":"a/text:batch"}),
            |_| {
                let mut catalog = listing();
                catalog.models.sort_by_key(|model| (model.id != PREFERRED[1], model.id == PREFERRED[0]));
                Ok(catalog)
            },
            || false,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["has_key"], false);
        assert_eq!(body["models"][0]["id"], PREFERRED[1]);
        assert_eq!(body["models"][1]["id"], "a/text");
        assert_eq!(body["models"][2]["id"], PREFERRED[0]);
        assert_eq!(body["default"], PREFERRED[0]);

        let (status, body) = get_models(json!({}), |_| Err("offline".into()), || panic!("unexpected key lookup")).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body, json!({"error":"catalog","detail":"offline"}));
    }

    #[tokio::test]
    async fn empty_chat_keeps_its_http_error_contract() {
        let root = tempfile::tempdir().unwrap();
        let app = Router::new().route("/chat", post(chat)).with_state(AppState::new(root.path()));
        let request = Request::builder()
            .method("POST")
            .uri("/chat")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"messages":[{"role":"user","content":"  "}]}"#))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(body["error"], "chat_empty");
        assert!(!body["detail"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn panel_events_keep_the_sse_data_envelope() {
        let events = [json!({"type":"text","text":"Привет 🌍"}), json!({"type":"done","cost":0.25})];
        let (send, received) = mpsc::channel(2);
        for event in &events {
            send.send(event.clone()).await.unwrap();
        }
        drop(send);
        let response = event_stream(received);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let body = std::str::from_utf8(&bytes).unwrap();
        let decoded: Vec<Value> = body
            .split("\n\n")
            .filter(|event| !event.is_empty())
            .map(|event| serde_json::from_str(event.strip_prefix("data: ").unwrap()).unwrap())
            .collect();
        assert_eq!(decoded, events);
    }
}
