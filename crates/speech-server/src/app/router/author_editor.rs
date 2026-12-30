//! Private editor operations. Paths are selected here from each protocol's
//! operations; neither a URI nor an owner token is supplied by the webview.
use super::AppState;
use crate::app::{performance_reply, service, PERFORMANCE_API};
use crate::speech::acting_api;
use axum::http::{header, HeaderValue, Method};
use serde_json::Value;
use tower::ServiceExt;

fn port() -> Result<u16, &'static str> {
    service::bound_port().ok_or("acting_unavailable")
}

impl AppState {
    pub async fn author_transfer(operation: &str, body: Value) -> Result<Value, String> {
        let payload = serde_json::json!({"operation":operation, "body":body});
        let mut request = super::acting_settings::author_request(port()?, Some(payload));
        *request.uri_mut() = "/voices/transfer/review".parse().expect("static route");
        *request.method_mut() = Method::POST;
        let api = PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let response = api.clone().oneshot(request).await.expect("infallible router");
        if !response.status().is_success() { return Err(response.status().as_u16().to_string()); }
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024).await.map_err(|_| "acting_response")?;
        serde_json::from_slice(&bytes).map_err(|_| "acting_response".into())
    }

    /// The caller is the native main editor with a lease, not a web client.
    pub async fn author_personal(
        pid: &str, editor: &str, nonce: &str, revision: u64, body: Value,
    ) -> Result<Value, String> {
        // Never let a missing or malformed personal request fall through to
        // ordinary packaging, even if a renderer invokes the command directly.
        if !body["audio"].is_boolean() || body["personal"]["expected_revision"].as_u64() != Some(revision)
            || !matches!(body["personal"]["op"].as_str(), Some("preview" | "commit"))
        {
            return Err("400".into());
        }
        let mut request = Self::author_performance_request(port()?, pid, editor, Some(nonce), Some(revision), false)?;
        *request.uri_mut() = format!("/projects/{pid}/package").parse().map_err(|_| "400")?;
        *request.method_mut() = Method::POST;
        request.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(body.to_string());
        let api = PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let response = api.clone().oneshot(request).await.expect("infallible router");
        if !response.status().is_success() { return Err(response.status().as_u16().to_string()); }
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await.map_err(|_| "acting_response")?;
        serde_json::from_slice(&bytes).map_err(|_| "acting_response".into())
    }

    pub async fn author_capture(
        pid: &str, editor: &str, nonce: &str, revision: u64, operation: &str, body: Value,
    ) -> Result<Value, String> {
        if !matches!(operation, "start" | "stop" | "cancel" | "confirm") {
            return Err("invalid_operation".into());
        }
        let request = Self::performance_post(port()?, pid, editor, nonce, revision, &format!("capture/{operation}"), body)?;
        performance_reply(request).await.map(|(_, value)| value)
    }

    pub async fn author_line(
        pid: &str, editor: &str, nonce: &str, revision: u64, bid: &str, operation: &str, body: Value,
    ) -> Result<Value, String> {
        if matches!(operation, "listen" | "audition/listen") { return Err("invalid_operation".into()); }
        let request = Self::author_line_request(port()?, pid, editor, nonce, revision, bid, true, operation, body)?;
        performance_reply(Self::with_line_private_audition(request, true)).await.map(|(_, value)| value)
    }

    pub async fn author_line_audio(
        pid: &str, editor: &str, nonce: &str, revision: u64, bid: &str, operation: &str, body: Value,
    ) -> Result<Vec<u8>, String> {
        if !matches!(operation, "listen" | "audition/listen") { return Err("invalid_operation".into()); }
        let request = Self::author_line_request(port()?, pid, editor, nonce, revision, bid, true, operation, body)?;
        let api = PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let response = api.clone().oneshot(Self::with_line_private_audition(request, true)).await.expect("infallible router");
        acting_api::audition::audio_reply(response).await
    }

    pub async fn author_pronunciation(
        pid: &str, editor: &str, nonce: &str, revision: u64, bid: &str, operation: &str, body: Value,
    ) -> Result<Value, String> {
        let request = Self::author_pronunciation_request(port()?, pid, bid, editor, nonce, revision, operation, body)?;
        performance_reply(request).await.map(|(_, value)| value)
    }

    pub async fn author_ipa_suggestions(
        pid: &str, bid: &str, revision: u64, body: Value,
    ) -> Result<Value, String> {
        let request = Self::author_ipa_suggestions_request(port()?, pid, bid, revision, body)?;
        performance_reply(request).await.map(|(_, value)| value)
    }
}
