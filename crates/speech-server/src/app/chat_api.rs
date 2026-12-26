//! HTTP/SSE adapters for the Assistant panel.

use super::chat::{agent_conversation, assistant, conversation, ChatBody, Paths};
use super::tools;
use crate::integrations::openrouter::{catalog, CachedCatalog};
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
    if body.messages.iter().all(|m| m.content.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "chat_empty", "detail": t!("chat-empty") })),
        )
            .into_response();
    }
    let (events, received) = mpsc::channel::<Value>(256);
    if assistant(&st.models_root) == "agent" {
        tokio::spawn(agent_conversation(body, events));
    } else {
        let Some(key) = crate::engines::models::openrouter_key() else {
            return (
                StatusCode::PRECONDITION_FAILED,
                Json(json!({ "error": "no_key", "detail": t!("cloud-no-key", provider = "OpenRouter") })),
            )
                .into_response();
        };
        if body.model.trim().is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "no_model", "detail": t!("chat-no-model") })),
            )
                .into_response();
        }
        tokio::spawn(conversation(
            Paths {
                repo_root: st.repo_root.clone(),
                models_root: st.models_root.clone(),
            },
            body,
            key,
            events,
        ));
    }
    event_stream(received)
}

fn event_stream(received: mpsc::Receiver<Value>) -> Response {
    let stream = tokio_stream::wrappers::ReceiverStream::new(received)
        .map(|event| Ok::<Event, Infallible>(Event::default().data(event.to_string())));
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

/// GET /chat/models: who answers, and either agent availability or the usable OpenRouter models.
pub async fn models(State(st): State<AppState>) -> Response {
    models_with(st, catalog, || crate::engines::models::openrouter_key().is_some()).await
}

async fn models_with(st: AppState, load_catalog: fn(&Path) -> Result<CachedCatalog, String>, has_key: fn() -> bool) -> Response {
    let responder = assistant(&st.models_root);
    if responder == "agent" {
        return Json(json!({
            "assistant": responder,
            "models": [],
            "default": null,
            "has_key": false,
            "agent_connected": tools::agent_present(),
            "agent_polling": tools::assistant::agent_polling(),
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
    let chosen = crate::engines::models::load_selection(&st.models_root)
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
    Json(json!({ "models": list, "default": default, "assistant": responder, "has_key": has_key() })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::{get, post}, Router};
    use tower::ServiceExt;

    async fn get_models(selection: Value, load_catalog: fn(&Path) -> Result<CachedCatalog, String>, has_key: fn() -> bool) -> (StatusCode, Value) {
        let root = tempfile::tempdir().unwrap();
        let mut st = AppState::new(root.path());
        st.models_root = root.path().join("test-models");
        std::fs::create_dir(&st.models_root).unwrap();
        std::fs::write(st.models_root.join("active.json"), selection.to_string()).unwrap();
        let app = Router::new()
            .route("/chat/models", get(move |State(st)| models_with(st, load_catalog, has_key)))
            .with_state(st);
        let request = Request::get("/chat/models").body(Body::empty()).unwrap();
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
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
