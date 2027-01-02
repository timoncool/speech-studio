use super::{capabilities_api::*, files::*, jobs_api::*, record_api::*, setup_api::*, ui_api::*};
use crate::app::{
    acting_settings,
    chat_api,
    cloud_api,
    diagnostics,
    duplex_api,
    endpoints,
    guard,
    hub,
    journal,
    openai_api,
    secrets_api,
    service,
    studio_settings,
    text_api as dict_api,
    timings,
    tools,
    url_api,
};
use crate::engines::tts_host;
use crate::listening::http as listen_api;
use crate::{mcp, AppState};

mod author_editor;
use crate::speech::{http as speech_api, talk as say_api};
use crate::speech::book_operations::{full_uuid, BookWindow, IMPORT_HEADER};
use crate::speech::http::director as director_api;
use crate::speech::acting_api;
use crate::voices::http as voice_api;
use crate::voices::voxcpm_api as vox;
use axum::routing::{delete, get, post};
use axum::Router;

async fn live_metrics(state: axum::extract::State<AppState>,
    query: axum::extract::Query<std::collections::HashMap<String, String>>) -> axum::response::Response {
    use axum::response::IntoResponse;
    use crate::listening::process::active_profile;
    let profile = active_profile();
    let response = say_api::listen_metrics(state, query).await;
    if !response.status().is_success() { return response; }
    if profile != active_profile() {
        return super::refuse(axum::http::StatusCode::CONFLICT, "generation_changed", t!("listen-live-not-running"));
    }
    let bytes = match axum::body::to_bytes(response.into_body(), usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => return super::refuse(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(mut metrics) => {
            metrics["live_profile"] = profile;
            axum::Json(metrics).into_response()
        }
        Err(e) => super::refuse(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    }
}

#[cfg(test)]
mod tests;

async fn book_window(mut request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderMap, Method};

    let headers = request.headers();
    let route = request.extensions().get::<axum::extract::MatchedPath>().map(|path| path.as_str());
    let cancel = route == Some("/books/imports/{id}/cancel");
    let private_start = request.method() == Method::POST
        && matches!(route, Some("/books/preview" | "/projects/from-book")) && headers.contains_key(IMPORT_HEADER);
    if !cancel && !private_start {
        return next.run(request).await;
    }
    let single = |key: &str| single_header(headers, key);
    let host = if headers.contains_key(header::HOST) {
        single("host")
    } else {
        request.uri().authority().map(|authority| authority.as_str())
    };
    let Some(host) = host.filter(|name| valid_authority(name)) else {
        return BookWindow::forbidden();
    };
    // Reject before origin_guard can log the private cancellation path.
    let mut local = HeaderMap::new();
    let Ok(origin) = format!("http://{host}").to_ascii_lowercase().parse() else {
        return BookWindow::forbidden();
    };
    local.insert(header::ORIGIN, origin);
    let serialized_origin = single("origin").and_then(|value| value.split_once("://")).is_some_and(|(scheme, name)| {
        scheme.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
            && valid_authority(name)
    });
    if !serialized_origin || !guard::local_origin(&local) || !guard::local_origin(headers) {
        return BookWindow::forbidden();
    }
    // A preflight names the window header but doesn't carry its value.
    let agent = crate::app::agent::by_agent(headers);
    if request.method() != Method::POST {
        if agent { return BookWindow::forbidden(); }
        return next.run(request).await;
    }
    let Some(window) = single("x-speech-window").and_then(full_uuid).filter(|_| !agent) else {
        // This refusal precedes the CORS layer. Only the already validated
        // local origin may read its detail, never a rejected origin above.
        let mut response = BookWindow::forbidden();
        response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, headers[header::ORIGIN].clone());
        response.headers_mut().insert(header::VARY, axum::http::HeaderValue::from_static("Origin"));
        return response;
    };
    request.extensions_mut().insert(BookWindow(window));
    next.run(request).await
}

#[derive(Clone)]
struct BookReply;

impl AppState {
    pub(crate) fn import_error(error: String) -> axum::response::Response {
        use axum::http::StatusCode;
        if error == Self::IMPORT_PENDING {
            super::refuse(StatusCode::CONFLICT, Self::IMPORT_PENDING, "project import pending")
        } else {
            tracing::warn!("project visibility: {error}");
            super::refuse(StatusCode::SERVICE_UNAVAILABLE, "import_unavailable", "cannot verify project visibility")
        }
    }
}

async fn project_access(
    axum::Extension(super::revisions::Workspace(workspace)): axum::Extension<super::revisions::Workspace>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::extract::{FromRequestParts, MatchedPath, RawPathParams};
    use axum::response::IntoResponse;
    let route = request.extensions().get::<MatchedPath>().map(MatchedPath::as_str);
    if !route.is_some_and(|path| path.contains("{pid}")) {
        return next.run(request).await;
    }
    // Render probes, downloads and the export list use the render protocol's 423.
    let render_read = matches!(route, Some("/projects/{pid}/exports" | "/projects/{pid}/exports/{file}"));
    let denied = |error: String| {
        if render_read && error == AppState::IMPORT_PENDING {
            super::refuse(axum::http::StatusCode::LOCKED, AppState::IMPORT_PENDING, "project import pending")
        } else {
            AppState::import_error(error)
        }
    };
    let (mut parts, body) = request.into_parts();
    let params = match RawPathParams::from_request_parts(&mut parts, &()).await {
        Ok(params) => params,
        Err(error) => return error.into_response(),
    };
    let request = axum::extract::Request::from_parts(parts, body);
    let Some((_, pid)) = params.iter().find(|(key, _)| *key == "pid") else {
        return next.run(request).await;
    };
    if !crate::platform::workspace::is_pid(pid) {
        return next.run(request).await;
    }
    if let Err(error) = AppState::check_import(&workspace, pid) {
        return denied(error);
    }
    let response = next.run(request).await;
    // A file-only handler may have opened a directory installed during the request.
    match AppState::check_import(&workspace, pid) {
        Ok(()) => response,
        Err(error) => denied(error),
    }
}

async fn transfer_proposal(
    axum::extract::State((app, inbox)): axum::extract::State<(AppState, voice_api::approvals::Inbox)>,
    request: axum::extract::Request, next: axum::middleware::Next,
) -> axum::response::Response {
    let Some(owner) = tools::proposal_owner(&request) else { return next.run(request).await };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 8192).await else {
        return super::refuse(axum::http::StatusCode::PAYLOAD_TOO_LARGE, "request_limit", "transfer");
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return super::refuse(axum::http::StatusCode::BAD_REQUEST, "invalid_proposal", "transfer");
    };
    if parts.uri.path() == "/voices/transfer/keep" && value.get("action").is_none() {
        return next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes))).await;
    }
    inbox.propose(&app, owner, parts.uri.path(), value).await
}

async fn track_request(request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    if matches!(request.uri().path(), "/voices/transfer/suggest" | "/voices/transfer/reference" | "/voices/transfer/reveal")
        && tools::proposal_owner(&request).is_none()
    {
        let headers = request.headers();
        let local = match single_header(headers, "origin").and_then(|value| value.split_once("://")) {
            Some(("tauri", "localhost")) => true,
            Some(("http" | "https", host)) => valid_authority(host) && guard::local_origin(headers),
            _ => false,
        };
        if !local || !single_header(headers, "host").is_some_and(valid_authority)
            || single_header(headers, "x-speech-window").is_none()
            || tools::by_agent(headers) || super::current_actor() == "agent"
        {
            return super::refuse(axum::http::StatusCode::FORBIDDEN, "transfer_window_only", "window");
        }
    }
    if request.extensions().get::<axum::extract::MatchedPath>().is_some_and(|route| route.as_str() == "/projects/from-book") {
        let response = tools::track(request, next).await;
        // A revision race at storage commit makes track replace the handler's
        // response. Do not translate cancellation or duplicate UUIDs as conflicts.
        if response.status() == axum::http::StatusCode::CONFLICT && response.extensions().get::<BookReply>().is_none() {
            return BookWindow::project_changed();
        }
        return response;
    }
    if request.method() == axum::http::Method::PUT && request.headers().contains_key("x-speech-window")
        && request.extensions().get::<axum::extract::MatchedPath>().is_some_and(|route| route.as_str() == "/projects/{pid}")
    {
        // Dropping the HTTP future cannot stop a blocking PUT writer. Keep its
        // rebuild guard alive with it, starting the request context in that task.
        return match super::joined(tokio::spawn(tools::track(request, next)).await) {
            Ok(response) | Err(response) => response,
        };
    }
    tools::track(request, next).await
}

async fn put_project(
    state: axum::extract::State<AppState>,
    path: axum::extract::Path<String>,
    #[cfg(test)] gate: Option<axum::Extension<std::sync::Arc<tokio::sync::Barrier>>>,
    #[cfg(test)] waiting: Option<axum::Extension<std::sync::Arc<tokio::sync::Notify>>>,
    body: axum::Json<serde_json::Value>,
) -> axum::response::Response {
    let origin = super::context::save_origin();
    // track parsed the revision and validated the project segment. A book POST can
    // outlive its HTTP client, so protect the PUT even before the window sees SSE.
    let boundary;
    let _snapshot = if let Some(base) = origin.expected.filter(|_| origin.observed.is_some() && origin.actor.starts_with("window:")) {
        boundary = state.book_operations.rebuild_boundary(&path.0);
        #[cfg(test)]
        if let Some(axum::Extension(waiting)) = waiting { waiting.notify_one(); }
        // Contention is not a conflict: cancellation and failed writes leave
        // the previous boundary intact, including for a closing window's PUT.
        let revision = boundary.read().await;
        if base < *revision {
            return BookWindow::project_changed();
        }
        Some(revision)
    } else {
        None
    };
    #[cfg(test)]
    if let Some(axum::Extension(gate)) = gate {
        gate.wait().await;
        gate.wait().await;
    }
    speech_api::put(state, path, body).await
}

fn single_header<'a>(headers: &'a axum::http::HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).into_iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn valid_authority(value: &str) -> bool {
    value.parse::<axum::http::uri::Authority>().is_ok_and(|name| {
        !name.host().is_empty() && !value.contains('@') && (value == name.host() || name.port_u16().is_some())
    })
}

async fn vox_window(request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderValue, Method, StatusCode};
    let headers = request.headers();
    let origin = match single_header(headers, "origin").and_then(|value| value.split_once("://")) {
        Some(("tauri", "localhost")) => true,
        Some(("http" | "https", host)) => valid_authority(host) && guard::local_origin(headers),
        _ => !headers.contains_key(header::ORIGIN) && request.method() == Method::GET,
    };
    if !origin || !single_header(headers, "host").is_some_and(valid_authority)
        || tools::by_agent(headers) || single_header(headers, "x-speech-window").is_none()
        || !super::current_actor().starts_with("window:")
    {
        return super::refuse(StatusCode::FORBIDDEN, "window_required", "window");
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn profiles_window(request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderValue, StatusCode};
    use axum::response::IntoResponse;

    let headers = request.headers();
    let window = single_header(headers, "x-speech-window");
    let host = !headers.contains_key(header::HOST) || single_header(headers, "host").is_some_and(valid_authority);
    let local = !headers.contains_key(header::ORIGIN)
        || match single_header(headers, "origin").and_then(|value| value.split_once("://")) {
            Some(("tauri", "localhost")) => true,
            Some(("http" | "https", host)) => valid_authority(host) && guard::local_origin(headers),
            _ => false,
        };
    if tools::by_agent(headers) || !host || !local || window.is_none_or(|id| id.trim().is_empty() || id.contains(',')) {
        return (StatusCode::FORBIDDEN, axum::Json(serde_json::json!({
            "error": "profiles_window_only", "detail": "window"
        }))).into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl AppState {
    /// Native IPC supplies the verified editor credentials, never the proposal.
    pub fn author_pronunciation_request(
        port: u16, pid: &str, bid: &str, editor: &str, nonce: &str, revision: u64,
        operation: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        if !matches!(operation, "pending" | "allow" | "reject" | "revoke" | "owner-status")
            || bid.trim().is_empty() || matches!(bid, "." | "..") || bid.contains(['/', '\\', ':'])
            || bid.chars().any(char::is_control)
        {
            return Err("bad_request");
        }
        let bid = percent_encoding::utf8_percent_encode(bid, percent_encoding::NON_ALPHANUMERIC);
        let mut request = Self::author_performance_request(port, pid, editor, Some(nonce), Some(revision), false)?;
        *request.uri_mut() = format!("/projects/{pid}/blocks/{bid}/pronunciation-requests/{operation}")
            .parse().map_err(|_| "invalid_target")?;
        *request.method_mut() = axum::http::Method::POST;
        request.headers_mut().insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(body.to_string());
        Ok(request)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub fn author_stress_audition_request(
        port: u16, pid: &str, bid: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        if !matches!(operation, "words" | "preview" | "render" | "status" | "audio" | "cancel" | "adopt"
            | "pinyin-receipt" | "pinyin-assess")
            || matches!(bid, "." | "..")
            || bid.contains(['/', '\\']) || bid.chars().any(char::is_control)
        {
            return Err("bad_request");
        }
        let mut request = Self::author_ipa_request(port, pid, bid, revision, Some(body))?;
        let base = request.uri().path().strip_suffix("/ipa-annotations").ok_or("invalid_target")?;
        *request.uri_mut() = format!("{base}/stress-audition/{operation}").parse().map_err(|_| "invalid_target")?;
        Ok(request)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub fn author_ipa_request(
        port: u16, pid: &str, bid: &str, revision: u64, action: Option<serde_json::Value>,
    ) -> Result<axum::extract::Request, &'static str> {
        if !crate::platform::workspace::is_pid(pid) || bid.trim().is_empty() {
            return Err("invalid_target");
        }
        let bid = percent_encoding::utf8_percent_encode(bid, percent_encoding::NON_ALPHANUMERIC);
        let mut request = acting_settings::author_request(port, None);
        if let Some(action) = action {
            *request.method_mut() = axum::http::Method::POST;
            request.headers_mut().insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/json"));
            *request.body_mut() = axum::body::Body::from(action.to_string());
        }
        *request.uri_mut() = format!("/projects/{pid}/blocks/{bid}/ipa-annotations").parse().map_err(|_| "invalid_target")?;
        request.headers_mut().insert(tools::REV_HEADER, revision.into());
        Ok(request)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub fn author_ipa_suggestions_request(
        port: u16, pid: &str, bid: &str, revision: u64, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        let mut request = Self::author_ipa_request(port, pid, bid, revision, Some(body))?;
        *request.uri_mut() = format!("{}/suggestions", request.uri().path()).parse().map_err(|_| "invalid_target")?;
        Ok(request)
    }

    pub fn with_line_private_audition(mut request: axum::extract::Request, enabled: bool) -> axum::extract::Request {
        if enabled {
            request.extensions_mut().insert(acting_api::line::PrivateEnabled);
        } else {
            request.extensions_mut().remove::<acting_api::line::PrivateEnabled>();
        }
        request
    }

    /// Only native IPC can opt the author window into the line editor.
    pub fn author_line_request(
        port: u16, pid: &str, editor: &str, nonce: &str, revision: u64, bid: &str,
        line_enabled: bool, operation: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        if !matches!(operation, "analyze" | "listen" | "recheck" | "preview" | "retain" | "reopen" | "rhythm"
            | "audition/plan" | "audition/start" | "audition/listen")
            || bid.trim().is_empty() || matches!(bid, "." | "..") || bid.contains(['/', '\\', ':'])
            || bid.chars().any(char::is_control)
        {
            return Err("bad_request");
        }
        let mut request = Self::author_performance_request(port, pid, editor, Some(nonce), Some(revision), false)?;
        let block = percent_encoding::utf8_percent_encode(bid, percent_encoding::NON_ALPHANUMERIC);
        *request.uri_mut() = format!("/projects/{pid}/blocks/{block}/performance/line/{operation}")
            .parse().map_err(|_| "bad_request")?;
        *request.method_mut() = axum::http::Method::POST;
        request.headers_mut().insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/json"));
        if line_enabled { request.extensions_mut().insert(acting_api::line::LineEnabled); }
        *request.body_mut() = axum::body::Body::from(body.to_string());
        Ok(request)
    }

    /// Native main editor only. The shell supplies the lease nonce, never the webview.
    pub async fn author_style_plan(
        pid: &str, editor: &str, nonce: &str, revision: u64, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if body["expected_revision"].as_u64() != Some(revision) {
            return Err("bad_request".into());
        }
        let path = format!("/projects/{pid}/performance/style-plan");
        Self::author_editor_post(pid, editor, nonce, revision, path, body).await
    }

    /// Native main editor only, with the same lease as the style plan.
    pub async fn author_reading(
        pid: &str, editor: &str, nonce: &str, bid: &str, commit: bool, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if bid.trim().is_empty() || matches!(bid, "." | "..") || bid.contains(['/', '\\', ':'])
            || bid.chars().any(char::is_control)
        {
            return Err("bad_request".into());
        }
        let draft = if commit { &body["draft"] } else { &body };
        let revision = draft["expected_revision"].as_u64().ok_or("bad_request")?;
        let block = percent_encoding::utf8_percent_encode(bid, percent_encoding::NON_ALPHANUMERIC);
        let suffix = if commit { "" } else { "/preview" };
        let path = format!("/projects/{pid}/blocks/{block}/performance/reading{suffix}");
        let reply = Self::author_editor_post(pid, editor, nonce, revision, path, body).await?;
        if reply["block_id"] != bid || reply["saved"] != commit {
            return Err("acting_response".into());
        }
        Ok(reply)
    }

    async fn author_editor_post(
        pid: &str, editor: &str, nonce: &str, revision: u64, path: String, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use axum::http::{header, HeaderValue, Method};
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let mut request = Self::author_performance_request(port, pid, editor, Some(nonce), Some(revision), false)?;
        *request.uri_mut() = path.parse().map_err(|_| "bad_request")?;
        *request.method_mut() = Method::POST;
        request.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(body.to_string());
        let (_, reply) = super::performance_reply(request).await?;
        if !reply["rev"].is_u64() { return Err("acting_response".into()); }
        Ok(reply)
    }

    /// Native IPC callers must first verify the main author webview, as for acting settings.
    pub fn author_audition_request(
        port: u16, pid: &str, editor: &str, nonce: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        if operation == "reference" || (operation == "audio" && body["action"] == "reference_audio") {
            return Self::performance_post(port, pid, editor, nonce, revision, "reference-review", body);
        }
        if operation == "prosody" || (operation == "audio" && body.get("action").is_some()) {
            let mut payload = body;
            let block = payload.as_object_mut().and_then(|map| map.remove("block_id")).ok_or("bad_request")?;
            let bid = block.as_str().ok_or("bad_request")?;
            if bid.trim().is_empty() || matches!(bid, "." | "..") || bid.contains(['/', '\\', ':'])
                || bid.chars().any(char::is_control)
                || !matches!((operation, payload["action"].as_str()),
                    ("prosody", Some("prepare" | "cancel" | "reveal")) | ("audio", Some("audio")))
            {
                return Err("bad_request");
            }
            let mut request = Self::performance_post(port, pid, editor, nonce, revision, "prosody", payload)?;
            let block = percent_encoding::utf8_percent_encode(bid, percent_encoding::NON_ALPHANUMERIC);
            *request.uri_mut() = format!("/projects/{pid}/blocks/{block}/performance/prosody")
                .parse().map_err(|_| "invalid_target")?;
            return Ok(request);
        }
        if !matches!(operation, "plan" | "request" | "status" | "cancel" | "audio" | "recheck" | "accept") {
            return Err("invalid_operation");
        }
        Self::performance_post(port, pid, editor, nonce, revision, &format!("audition/{operation}"), body)
    }

    pub fn author_batch_request(
        port: u16, pid: &str, editor: &str, nonce: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        if !matches!(operation, "preview" | "start" | "status" | "cancel") {
            return Err("invalid_operation");
        }
        Self::performance_post(port, pid, editor, nonce, revision, &format!("batch/{operation}"), body)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub async fn author_batch(
        pid: &str, editor: &str, nonce: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_batch_request(port, pid, editor, nonce, revision, operation, body)?;
        let (_, value) = super::performance_reply(request).await?;
        Ok(value)
    }

    fn performance_post(
        port: u16, pid: &str, editor: &str, nonce: &str, revision: u64, path: &str, body: serde_json::Value,
    ) -> Result<axum::extract::Request, &'static str> {
        let mut request = Self::author_performance_request(port, pid, editor, Some(nonce), Some(revision), false)?;
        *request.method_mut() = axum::http::Method::POST;
        *request.uri_mut() = format!("/projects/{pid}/performance/{path}").parse()
            .map_err(|_| "invalid_target")?;
        request.headers_mut().insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(body.to_string());
        Ok(request)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub async fn author_audition(
        pid: &str, editor: &str, nonce: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if operation == "audio" {
            return Err("invalid_operation".into());
        }
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_audition_request(port, pid, editor, nonce, revision, operation, body)?;
        let (_, value) = super::performance_reply(request).await?;
        Ok(value)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub async fn author_audition_audio(
        pid: &str, editor: &str, nonce: &str, revision: u64, body: serde_json::Value,
    ) -> Result<Vec<u8>, String> {
        use tower::ServiceExt;

        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_audition_request(port, pid, editor, nonce, revision, "audio", body)?;
        let api = super::PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let response = api.clone().oneshot(request).await.expect("infallible router");
        acting_api::audition::audio_reply(response).await
    }

    /// Native IPC callers must first verify the main author webview, as for acting settings.
    pub fn author_performance_request(
        port: u16, pid: &str, editor: &str, nonce: Option<&str>, revision: Option<u64>, close: bool,
    ) -> Result<axum::extract::Request, &'static str> {
        if !crate::platform::workspace::is_pid(pid) {
            return Err("invalid_project");
        }
        let mut request = acting_settings::author_request(port, None);
        *request.uri_mut() = format!("/projects/{pid}/performance").parse().map_err(|_| "invalid_project")?;
        if close {
            *request.method_mut() = axum::http::Method::DELETE;
        }
        let headers = request.headers_mut();
        headers.insert("x-acting-editor", editor.parse().map_err(|_| "invalid_editor")?);
        if let Some(value) = nonce {
            let mut value = axum::http::HeaderValue::from_str(value).map_err(|_| "invalid_nonce")?;
            value.set_sensitive(true);
            headers.insert("x-acting-nonce", value);
        }
        if let Some(value) = revision {
            headers.insert(tools::REV_HEADER, value.into());
        }
        Ok(request)
    }
}

async fn acting_window(mut request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{Method, StatusCode};
    if super::current_actor() == "agent" || request.method() == Method::HEAD {
        return super::refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let headers = request.headers();
    let expected = if headers.contains_key(tools::REV_HEADER) {
        let Some(rev) = single_header(headers, tools::REV_HEADER).and_then(|s| super::revisions::parse_revision(s.as_bytes())) else {
            return super::refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
        };
        Some(rev)
    } else {
        None
    };
    if request.uri().query().is_some() {
        return super::refuse(StatusCode::BAD_REQUEST, "bad_request", "query");
    }
    request.extensions_mut().insert(acting_api::Expected(expected));
    if request.extensions().get::<axum::extract::MatchedPath>().is_some_and(|route| {
        route.as_str() == "/projects/{pid}/performance/audition/request"
            || route.as_str().starts_with("/projects/{pid}/performance/batch/")
            || route.as_str().starts_with("/projects/{pid}/blocks/{bid}/performance/line/audition/")
    }) {
        // Disconnecting between spending the ticket and recording the queue ID
        // must not leave a replay with neither a ticket nor a receipt.
        return match super::joined(tokio::spawn(tools::track(request, next)).await) {
            Ok(response) | Err(response) => response,
        };
    }
    tools::track(request, next).await
}

pub fn build_router(state: AppState) -> Router {
    speech_setup::set_hf_credentials(crate::platform::credentials::hf_download_key);
    let stress_plans = speech_api::Plans::default();
    let requests = crate::speech::pronunciation::Requests::install(&state, stress_plans.clone());
    crate::components::load_downloaded(&state.repo_root);
    #[cfg(windows)]
    let state = {
        let mut state = state;
        if let Err(error) = crate::voices::voxcpm_profile::applied::bind(&mut state) {
            tracing::warn!("Cannot bind selected VoxCPM2 trainer: {error}");
        }
        state
    };
    crate::voices::voxcpm_apply::register(&state);
    journal::open(&state.repo_root);
    tts_host::watch_idle(state.models_root.clone());
    hub::note_backend();
    let catalogue_window = axum::middleware::from_fn(super::catalogue::window_only);
    let catalogue_limit = axum::extract::DefaultBodyLimit::max(super::catalogue::BODY_LIMIT);
    let profile_root = axum::Extension(mcp::profiles::Root(state.repo_root.clone()));
    let training = Router::new()
        .route("/voices/voxcpm/status", get(vox::status))
        .route("/voices/voxcpm/datasets", post(vox::upload).layer(
            axum::extract::DefaultBodyLimit::max(vox::UPLOAD_LIMIT)))
        .route("/voices/voxcpm/datasets/{id}", get(vox::dataset).post(vox::edit))
        .route("/voices/voxcpm/datasets/{id}/clips/{clip_id}", get(vox::clip))
        .route("/voices/voxcpm/runs", get(vox::runs).post(vox::start))
        .route("/voices/voxcpm/runs/{id}", get(vox::run))
        .route("/voices/voxcpm/runs/{id}/cancel", post(vox::cancel))
        .route("/voices/voxcpm/adapters", get(vox::adapters))
        .route("/voices/voxcpm/comparisons", get(vox::comparisons).post(vox::compare))
        .route("/voices/voxcpm/comparisons/{id}", get(vox::comparison))
        .route("/voices/voxcpm/comparisons/{id}/audio/{side}", get(vox::comparison_audio))
        .layer(axum::extract::DefaultBodyLimit::max(vox::JSON_LIMIT))
        .route_layer(axum::middleware::from_fn(vox_window));
    let transfers = voice_api::approvals::Inbox::default();
    let transfer_gate = axum::middleware::from_fn_with_state((state.clone(), transfers.clone()), transfer_proposal);
    let api = Router::new()
        .merge(training)
        .route("/health", get(service::health))
        .route("/engine/capabilities", get(capabilities))
        .route("/settings/hf-mirror", axum::routing::put(set_hf_mirror_source))
        .route(
            "/settings/acting",
            get(acting_settings::get).put(acting_settings::put)
                .layer(axum::extract::DefaultBodyLimit::max(acting_settings::LIMIT))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/engine/server/key",
            get(secrets_api::server_key_settings)
                .put(secrets_api::update_server_key)
                .delete(secrets_api::delete_server_key),
        )
        .route(
            "/engine/openrouter/settings",
            get(secrets_api::openrouter_settings)
                .put(secrets_api::update_openrouter_settings)
                .delete(secrets_api::delete_openrouter_settings),
        )
        .route(
            "/engine/huggingface/settings",
            get(secrets_api::hf_settings)
                .put(secrets_api::update_hf_settings)
                .delete(secrets_api::delete_hf_settings),
        )
        .route(
            "/engine/google/settings",
            get(secrets_api::google_settings)
                .put(secrets_api::update_google_settings)
                .delete(secrets_api::delete_google_settings),
        )
        .route("/engine/google/models", get(secrets_api::google_models))
        .route(
            "/engine/proxy/settings",
            get(secrets_api::proxy_settings).put(secrets_api::update_proxy_settings),
        )
        .route("/engine/proxy/test", post(endpoints::proxy_test))
        .route("/engine/select", post(endpoints::select_model))
        .route("/engine/presets", get(endpoints::presets_list))
        .route("/engine/preset", post(endpoints::preset_apply))
        .route("/engine/openrouter/models", get(endpoints::openrouter_models))
        .route("/engine/openrouter/voices", get(endpoints::openrouter_voices))
        .route("/engine/openrouter/verify", post(endpoints::openrouter_verify))
        .route("/engine/openrouter/catalog", get(endpoints::openrouter_catalog))
        .route("/engine/openrouter/catalog/refresh", post(endpoints::openrouter_catalog_refresh))
        .route("/engine/server/models", get(endpoints::server_models))
        .route("/setup/status", get(setup_status).route_layer(axum::middleware::from_fn(dictionary_projection)))
        .route("/setup/ipa-dictionaries/confirm", post(confirm_dictionary)
            .route_layer(axum::middleware::from_fn(acting_settings::author_only)))
        .route("/setup/catalogue", get(crate::components::catalogue_status))
        .route(
            "/setup/catalogue/check",
            post(super::catalogue::check).layer(catalogue_limit.clone()).route_layer(catalogue_window.clone()),
        )
        .route(
            "/setup/catalogue/accept",
            post(super::catalogue::accept).layer(catalogue_limit).route_layer(catalogue_window.clone()),
        )
        .route(
            "/setup/catalogue/refresh",
            post(crate::components::catalogue_refresh).route_layer(catalogue_window.clone()),
        )
        .route(
            "/setup/catalogue/rollback",
            post(crate::components::catalogue_rollback).route_layer(catalogue_window),
        )
        .route("/setup/download", post(setup_download))
        .route("/setup/cancel", post(setup_cancel).route_layer(axum::middleware::from_fn(dictionary_projection)))
        .route("/setup/remove", post(setup_remove))
        .route("/setup/open-models", post(setup_open_models))
        .route("/setup/browse", post(setup_browse))
        .route("/pick-folder", post(pick_folder))
        .route("/setup/import", post(setup_import))
        .route("/setup/storage", get(setup_storage))
        .route("/setup/storage/move", post(setup_storage_move))
        .route("/hw/snapshot", get(hw_snapshot))
        .route("/record/devices", get(record_devices))
        .route("/record/level", get(record_level))
        .route("/record/start", post(record_start))
        .route("/record/stop", post(record_stop))
        .route("/record/test", post(record_test))
        .route("/audio-tools/fish/batch", post(super::audio_tools::batch))
        .route("/record/dictation", post(dictation::handle).layer(axum::Extension(dictation::Sessions::default())))
        .route("/record/test/stop", post(record_test_stop))
        .route("/record/test/audio", get(record_test_audio))
        .route("/voices", get(voice_api::list))
        .route("/voices/exact-copies", post(voice_api::exact_copies))
        .route("/voices/download-pack", post(voices_download_pack))
        .route("/voices/catalog", get(voices_catalog))
        .route("/voice-gate", get(voice_gate_get).post(voice_gate_set))
        .route("/voice-gate/enroll", post(voice_gate_enroll))
        .route("/voice-gate/test", post(voice_gate_test))
        .route("/voice-gate/score", get(voice_gate_score))
        .route("/voice-gate/wake-score", get(voice_gate_wake_score))
        .route("/voice-gate/owner", delete(voice_gate_forget))
        .route("/voices/sample", get(voice_api::sample))
        .route("/voices/photo", get(voice_api::photo).post(voice_api::set_photo))
        .route("/voices/card", post(voice_api::set_card))
        .route("/voices/transcript", post(voice_api::set_transcript))
        .route("/voices/asr-options", get(voice_api::asr_options))
        .route("/voices/transcribe", post(voice_api::transcribe))
        .route("/voices/clean", post(voice_api::clean))
        .route("/voices/denoise", post(voice_api::denoise))
        .route("/voices/level", post(voice_api::level))
        .route("/voices/design", post(voice_api::design))
        .route("/voices/design/sample", get(voice_api::design_sample))
        .route("/voices/design/keep", post(voice_api::design_keep))
        .route("/voices/transfer", post(voice_api::transfer))
        .route(
            "/voices/transfer/reference",
            post(voice_api::transfer_reference).get(voice_api::reference_audio)
                .layer::<axum::extract::DefaultBodyLimit, std::convert::Infallible>(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::Extension(voice_api::References::default()))
                .route_layer(transfer_gate.clone()),
        )
        .route(
            "/voices/transfer/suggest",
            post(voice_api::suggest)
                .layer::<axum::extract::DefaultBodyLimit, std::convert::Infallible>(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::Extension(voice_api::Suggestions::default()))
                .route_layer(transfer_gate.clone()),
        )
        .route("/voices/transfer/sample", get(voice_api::transfer_sample))
        .route("/voices/transfer/reveal", post(voice_api::References::reveal)
            .layer(axum::extract::DefaultBodyLimit::max(8192)))
        .route("/voices/transfer/keep", post(voice_api::transfer_keep).route_layer(transfer_gate))
        .route(
            "/voices/transfer/review",
            post(voice_api::approvals::author)
                .layer::<axum::extract::DefaultBodyLimit, std::convert::Infallible>(axum::extract::DefaultBodyLimit::max(512))
                .layer(axum::Extension(transfers))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route("/voices/restore", post(voice_api::restore))
        .route("/voices/import", post(voice_api::import))
        .route("/voices/import-zip", post(voice_api::import_zip_route))
        .route("/voices/export", post(voice_api::export))
        .route("/voices/ref-candidates", post(voice_api::ref_candidates))
        .route("/voices/ref-select", post(voice_api::ref_select))
        .route("/voices/ref-apply", post(voice_api::ref_apply))
        .route("/voices/get", post(voices_get))
        .route("/voices/rename", post(voice_api::rename))
        .route("/voices/delete", post(voice_api::delete))
        .route("/settings/ui-lang", axum::routing::put(set_ui_lang))
        .route("/app/paths", get(studio_settings::app_paths))
        .route("/url/probe", get(url_api::probe_get).post(url_api::probe_post))
        .route("/url/fetches", get(url_api::fetches_list))
        .route("/url/fetches/{id}", get(url_api::fetch_get).delete(url_api::fetch_forget))
        .route("/url/fetches/{id}/cancel", post(url_api::fetch_cancel))
        .route("/url/fetches/{id}/resume", post(url_api::fetch_resume))
        .route("/url/tool", get(url_api::tool_status))
        .route("/url/tool/update", post(url_api::tool_update))
        .route("/engine/tags", get(speech_api::tags))
        .route("/engines", get(speech_api::engines))
        .route("/text/stress", post(speech_api::stress))
        .route("/text/direct-speech", post(speech_api::direct_speech))
        .merge(dict_api::router())
        .route("/cloud/catalog", get(cloud_api::catalog))
        .route("/cloud/catalog/refresh", post(cloud_api::refresh))
        .route("/cloud/form", get(cloud_api::form))
        .route("/cloud/estimate", post(cloud_api::estimate))
        .route("/cloud/keys", get(cloud_api::keys))
        .route(
            "/cloud/keys/{provider}",
            axum::routing::put(cloud_api::set_key).delete(cloud_api::delete_key),
        )
        .route("/cloud/keys/{provider}/check", post(cloud_api::check_key))
        .route("/cloud/spend", get(cloud_api::spend))
        .route("/v1/models", get(openai_api::models))
        .route("/openai/settings", get(openai_api::settings))
        .route("/openai/key", post(openai_api::new_key).delete(openai_api::delete_key))
        .route("/openai/log", get(openai_api::requests).delete(openai_api::clear_requests))
        .route("/v1/audio/speech", post(openai_api::speech))
        .route("/v1/audio/transcriptions", post(openai_api::transcriptions))
        .route("/listen/quick/text", post(listen_api::quick_text))
        .route("/listen/upload", post(listen_api::upload))
        .route("/listen/from-path", post(listen_api::from_path))
        .route("/separate", post(listen_api::separate_file))
        .route("/listen/record/start", post(listen_api::record_start))
        .route("/listen/record/stop", post(listen_api::record_stop))
        .route("/listen/record/live", get(listen_api::record_live))
        .route("/listen/watch", get(listen_api::watch_status).post(listen_api::watch_start))
        .route("/listen/watch/stop", post(listen_api::watch_stop))
        .route("/listen/{pid}", get(listen_api::get).put(listen_api::put))
        .route("/listen/{pid}/audio", get(listen_api::audio))
        .route("/listen/{pid}/process", post(listen_api::process))
        .route("/listen/{pid}/process/{preview_id}/copy", post(listen_api::process_copy))
        .route("/listen/{pid}/process/{preview_id}/{index}", get(listen_api::process_audio))
        .route("/listen/{pid}/transcribe", post(listen_api::transcribe))
        .route("/listen/{pid}/cut", post(listen_api::cut))
        .route("/listen/{pid}/export", post(listen_api::export))
        .route("/listen/subtitle-rules", get(listen_api::subtitle_rules))
        .route("/listen/{pid}/stats", get(listen_api::stats))
        .route("/listen/{pid}/check", post(listen_api::check))
        .route("/listen/{pid}/aligned", post(listen_api::aligned))
        .route("/listen/{pid}/to-speech", post(listen_api::to_speech))
        .route("/listen/{pid}/voices", post(listen_api::voices))
        .route("/listen/{pid}/speakers/match", post(listen_api::speakers_match))
        .route("/listen/{pid}/speakers/remember", post(listen_api::speaker_remember))
        .route("/speaker-profiles", get(listen_api::speaker_profiles))
        .route("/speaker-profiles/{name}", axum::routing::delete(listen_api::speaker_forget))
        .route("/projects/from_url", post(url_api::create_from_url))
        .route("/projects/podcast", post(director_api::podcast))
        .route("/projects/{pid}/cast", post(director_api::cast))
        .route("/projects", get(speech_api::list).post(speech_api::create))
        .route(
            "/projects/{pid}",
            get(speech_api::get).put(put_project).delete(speech_api::delete),
        )
        .route("/projects/{pid}/restore", post(speech_api::restore))
        .route("/projects/{pid}/text", post(speech_api::replace_text))
        .route("/projects/{pid}/synth", post(speech_api::synth))
        .route("/projects/{pid}/queue", get(speech_api::queue).delete(speech_api::queue_clear))
        .route("/projects/{pid}/google", get(speech_api::google_report))
        .route("/projects/{pid}/queue/{n}", axum::routing::delete(speech_api::queue_remove))
        .route("/history", get(speech_api::history))
        .route("/speech/live", get(duplex_api::events))
        .route(
            "/speech/live/archive/policy",
            get(say_api::archive_policy_get).put(say_api::archive_policy_put),
        )
        .route("/speech/live/archive/{pid}/promote", post(say_api::archive_promote))
        .route("/speech/live/archive/{pid}/lease", post(say_api::archive_lease))
        .route("/speech/say", post(say_api::start).delete(say_api::stop_all))
        .route(
            "/speech/say/{session}",
            get(say_api::state).post(say_api::text).delete(say_api::stop),
        )
        .route("/speech/listen", post(duplex_api::start).delete(duplex_api::stop))
        .route("/speech/listen/playback", post(duplex_api::playback)
            .layer(axum::extract::DefaultBodyLimit::max(2048)))
        .route("/speech/listen/next", get(say_api::listen_next))
        .route("/speech/listen/metrics", get(live_metrics))
        .route("/speech/listen/lines", get(say_api::listen_lines))
        .route("/speech/listen/floor", get(say_api::voice_floor))
        .route("/speech/bench", post(say_api::bench))
        .route("/speech/roles", get(say_api::roles))
        .route("/speech/role", post(say_api::role_set))
        .route("/speech/role/review", post(say_api::role_review))
        .route("/speech/listen/mute", post(duplex_api::mute))
        .route("/mic/state", get(say_api::mic_state_route))
        .route("/timings", get(timings::route))
        .route("/speech/say/voice", get(say_api::voice_get).post(say_api::voice_set))
        .route("/speech/say/{session}/continue", post(say_api::say_continue))
        .route("/speech/listen/text", post(say_api::listen_text))
        .route("/projects/{pid}/export", post(speech_api::export))
        .route("/projects/{pid}/blocks/{bid}/ref", post(speech_api::own_ref))
        .route("/projects/{pid}/blocks/{bid}/ab", post(speech_api::ab))
        .route("/projects/{pid}/blocks/{bid}/fix", post(speech_api::fix))
        .route("/projects/{pid}/blocks/{bid}/fragment", post(speech_api::fragment))
        .route("/projects/{pid}/enrich", post(director_api::enrich))
        .route("/projects/{pid}/extend", post(director_api::extend))
        .route("/projects/{pid}/package", post(speech_api::package))
        .route("/speechproj/import", post(speech_api::import_package))
        .route("/projects/from-subtitles", post(speech_api::from_subtitles))
        .route("/books/preview", post(speech_api::book_preview))
        .route("/books/imports/{id}/cancel", post(speech_api::cancel_book_import))
        .route("/books/{id}/chapters/{index}", get(speech_api::book_chapter))
        .route("/projects/from-book", post(|state, request| async move {
            let mut response = speech_api::from_book(state, request).await;
            response.extensions_mut().insert(BookReply);
            response
        }))
        .route("/projects/{pid}/export-check", get(speech_api::export_check))
        .route("/projects/{pid}/quality", get(speech_api::quality))
        .route("/projects/{pid}/check", post(speech_api::check))
        .route("/projects/{pid}/lint", get(speech_api::lint))
        .route("/projects/{pid}/auto-cast", get(speech_api::auto_cast))
        .route("/projects/{pid}/timeline", get(speech_api::timeline))
        .route("/projects/{pid}/director/annotations", get(director_api::annotations).post(director_api::save_annotation))
        .route("/projects/{pid}/director/annotations/{id}", delete(director_api::delete_annotation))
        .route("/projects/{pid}/director/decisions", post(director_api::decision))
        .route("/projects/{pid}/director/baselines", get(director_api::baselines).post(director_api::create_baseline))
        .route("/projects/{pid}/director/baselines/{id}", axum::routing::put(director_api::replace_baseline))
        .route("/projects/{pid}/director/baselines/{id}/compare", post(director_api::compare_baseline))
        .route("/projects/{pid}/director/review", post(director_api::review))
        .route("/projects/{pid}/director/previews", post(director_api::previews))
        .route("/projects/{pid}/director/previews/{token}", get(director_api::preview_audio))
        .route("/projects/{pid}/director/pronunciation", post(director_api::pronunciation))
        .route("/projects/{pid}/director/candidates", post(director_api::candidate))
        .route("/projects/{pid}/director/compare", post(director_api::compare))
        .route("/projects/{pid}/director/compare/decision", post(director_api::compare_decision))
        .route("/projects/{pid}/save-export", post(speech_api::save_export))
        .route("/projects/{pid}/takes/{file}", get(speech_api::take_file))
        .route("/projects/{pid}/takes/{file}/peaks", get(speech_api::take_peaks))
        .route("/projects/{pid}/media/{file}", get(speech_api::media_file))
        .route("/projects/{pid}/media/{file}/peaks", get(speech_api::media_peaks))
        .route("/projects/{pid}/tracks/import", post(speech_api::tracks_import))
        .route("/projects/{pid}/tracks/upload", post(speech_api::tracks_upload))
        .route("/projects/{pid}/tracks/music", post(speech_api::tracks_music))
        .route("/music/studios", get(speech_api::music_studios))
        .route("/projects/{pid}/dictionary/try", post(speech_api::try_rule))
        .route("/projects/{pid}/tries/{file}", get(speech_api::try_file))
        .route("/projects/{pid}/exports/{file}", get(speech_api::export_file))
        .route("/projects/{pid}/exports", get(speech_api::exports_list))
        .route("/renders", get(speech_api::renders))
        .route("/projects/{pid}/exports-to-folder", post(speech_api::exports_to_folder))
        .route("/projects/{pid}/exports/{file}/reveal", post(speech_api::export_reveal))
        .route("/projects/{pid}/exports/{file}/save-as", post(speech_api::export_save_as))
        .route("/chat", post(chat_api::chat))
        .route("/chat/models", get(chat_api::models))
        .route("/diagnostics", get(diagnostics::get))
        .route("/diagnostics/report", post(diagnostics::make_report))
        .route("/diagnostics/report/reveal", post(diagnostics::reveal_report))
        .route("/diagnostics/logs/reveal", post(diagnostics::reveal_logs))
        .route("/journal", get(journal::read).post(journal::write).delete(journal::clear))
        .route("/journal/{id}", axum::routing::delete(journal::remove))
        .route("/jobs", get(jobs_list))
        .route("/jobs/{job_id}", get(job_get)
            .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::audition::public_job)))
        .route("/jobs/{job_id}/cancel", post(job_cancel)
            .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::audition::public_job)))
        .route("/jobs/{job_id}/events", get(job_events)
            .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::audition::public_job)))
        .fallback(spa_fallback)
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(axum::Extension(duplex_api::Sessions::default()))
        .layer(axum::middleware::from_fn(track_request))
        .route(
            "/projects/{pid}/blocks/{bid}/pronunciation-requests/pending",
            post(crate::speech::pronunciation::owner)
                .layer::<_, std::convert::Infallible>(axum::Extension(requests.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/pronunciation-requests/allow",
            post(crate::speech::pronunciation::owner)
                .layer::<_, std::convert::Infallible>(axum::Extension(requests.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/pronunciation-requests/reject",
            post(crate::speech::pronunciation::owner)
                .layer::<_, std::convert::Infallible>(axum::Extension(requests.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/pronunciation-requests/revoke",
            post(crate::speech::pronunciation::owner)
                .layer::<_, std::convert::Infallible>(axum::Extension(requests.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/pronunciation-requests/owner-status",
            post(crate::speech::pronunciation::owner)
                .layer::<_, std::convert::Infallible>(axum::Extension(requests.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/words",
            post(speech_api::stress_words)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/preview",
            post(speech_api::stress_preview)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/render",
            post(speech_api::stress_action)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/status",
            post(speech_api::stress_action)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/audio",
            post(speech_api::stress_action)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/cancel",
            post(speech_api::stress_action)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/adopt",
            post(speech_api::stress_action)
                .layer::<_, std::convert::Infallible>(axum::Extension(stress_plans.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/pinyin-receipt",
            post(speech_api::personal)
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/stress-audition/pinyin-assess",
            post(speech_api::personal)
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/duplicate-blocks",
            post(speech_api::duplicate_blocks)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/ipa-annotations",
            get(speech_api::ipa_get).post(speech_api::ipa_post)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/ipa-annotations/suggestions",
            post(speech_api::ipa_suggestions)
                .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only)),
        )
        .route(
            "/projects/{pid}/performance",
            get(acting_api::discover).delete(acting_api::close)
                .layer(axum::Extension(acting_api::BatchEnabled))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/batch/preview",
            post(acting_api::batch_route::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/batch/start",
            post(acting_api::batch_route::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/batch/status",
            post(acting_api::batch_route::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/batch/cancel",
            post(acting_api::batch_route::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/plan",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/request",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/status",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/cancel",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/audio",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/recheck",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/audition/accept",
            post(acting_api::audition::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/reference-review",
            post(acting_api::reference_review::handle)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/style-plan",
            post(acting_api::style_plan)
                .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/retain",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/reopen",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/analyze",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/listen",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/recheck",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/rhythm",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/preview",
            post(acting_api::line::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/audition/plan",
            post(acting_api::line::audition)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/audition/start",
            post(acting_api::line::audition)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/line/audition/listen",
            post(acting_api::line::audition)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/style",
            post(acting_api::line::measure)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/prosody",
            post(acting_api::prosody_cancel::handle)
                .layer(axum::extract::DefaultBodyLimit::max(4096))
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/reading/preview",
            post(acting_api::reading::preview)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/reading",
            post(acting_api::reading::commit)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/blocks/{bid}/performance/unlink",
            post(acting_api::unlink)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/capture/start",
            post(acting_api::capture::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/capture/stop",
            post(acting_api::capture::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/capture/cancel",
            post(acting_api::capture::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/capture/confirm",
            post(acting_api::capture::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .route(
            "/projects/{pid}/performance/capture/{sample_id}",
            delete(acting_api::capture::handle)
                .route_layer(axum::middleware::from_fn(acting_window))
                .route_layer(axum::middleware::from_fn(acting_settings::author_only))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), acting_api::enabled)),
        )
        .layer(axum::middleware::from_fn(project_access))
        .layer(axum::Extension(super::revisions::Workspace(state.workspace.clone())))
        .merge(hub::router())
        .with_state(state);
    // counted before the MCP tools take the router, so an agent's calls count as the features they use
    let api = hub::track(api);
    tools::install(api.clone());
    let api = api
        .route(
            "/mcp",
            post(mcp::handle_http)
                .layer(axum::extract::DefaultBodyLimit::max(mcp::TRANSPORT_LIMIT))
                .route_layer(profile_root.clone()),
        )
        .route("/mcp/status", get(tools::status))
        .route(
            "/mcp/profiles",
            get(mcp::profiles::get)
                .put(mcp::profiles::put)
                .layer(profile_root)
                .route_layer(axum::middleware::from_fn(profiles_window)),
        )
        .route("/mcp/window", get(tools::window_events))
        .route(
            "/mcp/window/result",
            post(tools::window_result).layer(axum::extract::DefaultBodyLimit::max(mcp::TRANSPORT_LIMIT)),
        )
        .route("/mcp/window/focus", post(tools::window_focus))
        .route("/mcp/agent-llm/v1/chat/completions", post(tools::agent_llm))
        .layer(guard::cors())
        .layer(axum::middleware::from_fn(guard::origin_guard))
        .layer(axum::middleware::from_fn(book_window));
    service::connect_acting(&api);
    api
}
