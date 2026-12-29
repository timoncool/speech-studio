use super::{guard, tools, AppState};
use crate::components::{self, CandidateChanged, ChannelState};
use axum::body::Bytes;
use axum::extract::{FromRequest, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::num::NonZeroU64;

pub(super) const BODY_LIMIT: usize = 1024;

fn error(status: StatusCode, code: &str, detail: &str) -> Response {
    (status, Json(json!({ "code": code, "detail": detail }))).into_response()
}

pub(super) async fn window_only(request: Request, next: Next) -> Response {
    if tools::by_agent(request.headers()) || !guard::local_origin(request.headers()) {
        return error(StatusCode::FORBIDDEN, "catalogue_window_only", "Use the studio window to manage the catalogue.");
    }
    next.run(request).await
}

pub(super) struct CatalogueJson<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for CatalogueJson<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        let content_type = request.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
        if !content_type.is_some_and(|value| value.split(';').next().unwrap().trim().eq_ignore_ascii_case("application/json")) {
            return Err(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "catalogue_json_required", "Expected application/json."));
        }
        let bytes = Bytes::from_request(request, state).await.map_err(|failure| {
            if failure.status() == StatusCode::PAYLOAD_TOO_LARGE {
                error(StatusCode::PAYLOAD_TOO_LARGE, "catalogue_body_too_large", "Catalogue request too large.")
            } else {
                error(StatusCode::BAD_REQUEST, "bad_catalogue_request", "Could not read the catalogue request.")
            }
        })?;
        // Serde also accepts positional arrays for named structs. Only JSON objects are part of this API.
        let invalid = || error(StatusCode::BAD_REQUEST, "bad_catalogue_request", "Invalid catalogue request object.");
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(invalid());
        }
        serde_json::from_slice(&bytes).map(Self).map_err(|_| invalid())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    #[serde(default)]
    offline: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Accept {
    revision: NonZeroU64,
    digest: String,
}

#[derive(Clone, Copy)]
enum Action {
    Check,
    Accept,
}

fn reply(action: Action, result: anyhow::Result<ChannelState>) -> Response {
    match result {
        Ok(state) => Json(state).into_response(),
        Err(err) if err.is::<CandidateChanged>() => {
            error(StatusCode::CONFLICT, "catalogue_changed", "The catalogue candidate changed. Check again.")
        }
        Err(_) => match action {
            Action::Check => error(StatusCode::BAD_GATEWAY, "catalogue_check_failed", "Could not check the component catalogue."),
            Action::Accept => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "catalogue_accept_failed",
                "Could not save the component catalogue.",
            ),
        },
    }
}

pub(super) async fn check(State(state): State<AppState>, CatalogueJson(body): CatalogueJson<Check>) -> Response {
    reply(Action::Check, components::check_candidate(&state.repo_root, body.offline).await)
}

pub(super) async fn accept(State(state): State<AppState>, CatalogueJson(body): CatalogueJson<Accept>) -> Response {
    if body.digest.len() != 64 || !body.digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return error(StatusCode::BAD_REQUEST, "bad_catalogue_request", "Expected a 64-character lowercase hexadecimal digest.");
    }
    let result = tokio::task::spawn_blocking(move || {
        components::accept_candidate(&state.repo_root, body.revision.get(), &body.digest)
    })
    .await
    .unwrap_or_else(|err| Err(err.into()));
    reply(Action::Accept, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::Router;
    use serde_json::Value;
    use tower::ServiceExt;

    const SECRET: &str = "https://user:password@example.invalid/private/path?token=secret";

    async fn read(response: Response, expected: StatusCode) -> Value {
        assert_eq!(response.status(), expected);
        let bytes = to_bytes(response.into_body(), 16 * 1024).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        for private in ["password", "example.invalid", "/private", "secret"] {
            assert!(!text.contains(private), "{text}");
        }
        serde_json::from_str(text).unwrap()
    }

    #[tokio::test]
    async fn check_outcomes_are_state_but_errors_are_typed_and_redacted() {
        for check_status in ["unavailable", "rejected", "conflict", "stale"] {
            let state = ChannelState {
                revision: 1,
                updated_at: "2026-12-10".into(),
                source: "built-in",
                can_rollback: false,
                status: "error".into(),
                overrides_count: 1,
                built_in_revision: 1,
                checked_at: Some(123),
                checked_url: (check_status == "stale").then_some("https://example.org/components.json"),
                refresh_error: Some("channel diagnostic".into()),
                digest: "a".repeat(64),
                candidate: None,
                check_status,
                highest_revision: 2,
            };
            let expected = json!(state);
            assert_eq!(read(reply(Action::Check, Ok(state)), StatusCode::OK).await, expected);
        }
        for (action, status, code) in [
            (Action::Check, StatusCode::BAD_GATEWAY, "catalogue_check_failed"),
            (Action::Accept, StatusCode::INTERNAL_SERVER_ERROR, "catalogue_accept_failed"),
        ] {
            let changed = anyhow::Error::new(CandidateChanged).context(SECRET);
            let conflict = read(reply(action, Err(changed)), StatusCode::CONFLICT).await;
            assert_eq!(conflict["code"], "catalogue_changed");
            let other = anyhow::anyhow!("{CandidateChanged}: {SECRET}");
            let failure = read(reply(action, Err(other)), status).await;
            assert_eq!(failure["code"], code);
            assert!(failure["detail"].as_str().is_some_and(|detail| !detail.is_empty()));
        }
    }

    fn request(action: &str, body: String) -> Request {
        Request::builder()
            .method(if action.is_empty() { "GET" } else { "POST" })
            .uri(format!("/setup/catalogue{action}"))
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::ORIGIN, "http://tauri.localhost")
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .body(Body::from(body))
            .unwrap()
    }

    async fn send(api: &Router, action: &str, body: String, expected: StatusCode) -> Value {
        let response = api.clone().oneshot(request(action, body)).await.unwrap();
        read(response, expected).await
    }

    #[tokio::test]
    async fn window_routes_check_without_publishing_and_accept_only_the_reviewed_pair() {
        const CHILD: &str = "SPEECH_TEST_CATALOGUE_CHILD_ROOT";
        // The assembled router installs process-wide tools, journal and catalogue state.
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::catalogue::tests::window_routes_check_without_publishing_and_accept_only_the_reviewed_pair",
                    "--nocapture",
                ])
                .env(CHILD, root.path())
                .env("SPEECH_STUDIO_ROOT", root.path())
                .env("SPEECH_STUDIO_MODELS_ROOT", root.path().join("models"))
                .env("SPEECH_STUDIO_VOICES", root.path().join("voices"))
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("test result: ok. 1 passed;"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let root = std::path::PathBuf::from(root);
        assert_eq!(super::super::models_root(&root), root.join("models"));
        let api = crate::build_router(AppState::new(&root));
        let initial = send(&api, "", String::new(), StatusCode::OK).await;
        assert_eq!(initial["check_status"], "idle");
        assert!(initial.get("components").is_none());
        assert_eq!(send(&api, "", String::new(), StatusCode::OK).await, initial);
        let revision = initial["revision"].as_u64().unwrap();
        let digest = initial["digest"].as_str().unwrap();
        let current = json!({"revision":revision, "digest":digest});
        let offline = json!({"offline":true});
        assert!(!serde_json::from_str::<Check>("{}").unwrap().offline);

        for action in ["/check", "/accept", "/refresh", "/rollback"] {
            for (name, value) in [("x-speech-agent", "0"), ("x-speech-agent", "1"), ("origin", "https://example.invalid")] {
                for body in [if action == "/accept" { current.to_string() } else { offline.to_string() }, "{".into()] {
                    let mut req = request(action, body);
                    req.headers_mut().insert(name, value.parse().unwrap());
                    let response = api.clone().oneshot(req).await.unwrap();
                    assert_eq!(response.status(), StatusCode::FORBIDDEN, "{action} {name}={value}");
                }
            }
        }

        for body in [
            json!({"offline":true, "url":SECRET}),
            json!({"offline":true, "repo_root":"C:/private", "pins":{}, "command":"install"}),
            json!({"offline":null}),
            json!({"offline":SECRET}),
            json!([true]),
        ] {
            send(&api, "/check", body.to_string(), StatusCode::BAD_REQUEST).await;
        }
        for body in [
            json!({}),
            json!({"digest":digest}),
            json!({"revision":revision}),
            json!({"revision":0, "digest":digest}),
            json!({"revision":-1, "digest":digest}),
            json!({"revision":1.5, "digest":digest}),
            json!({"revision":"1", "digest":digest}),
            json!({"revision":revision, "digest":"A".repeat(64)}),
            json!({"revision":revision, "digest":"g".repeat(64)}),
            json!({"revision":revision, "digest":"a".repeat(63)}),
            json!({"revision":revision, "digest":"a".repeat(65)}),
            json!({"revision":revision, "digest":SECRET}),
            json!({"revision":revision, "digest":digest, "catalogue":{"url":SECRET}}),
            json!([revision, digest]),
        ] {
            send(&api, "/accept", body.to_string(), StatusCode::BAD_REQUEST).await;
        }
        for (action, body) in [("/check", &offline), ("/accept", &current)] {
            let oversized = format!("{body}{}", " ".repeat(BODY_LIMIT));
            send(&api, action, oversized, StatusCode::PAYLOAD_TOO_LARGE).await;
            let mut req = request(action, body.to_string());
            req.headers_mut().remove(header::CONTENT_TYPE);
            read(api.clone().oneshot(req).await.unwrap(), StatusCode::UNSUPPORTED_MEDIA_TYPE).await;
        }
        assert_eq!(send(&api, "", String::new(), StatusCode::OK).await, initial);
        let checked = send(&api, "/check", offline.to_string(), StatusCode::OK).await;
        let mut expected = initial;
        expected["check_status"] = json!("offline");
        assert_eq!(checked, expected);
        assert_eq!(checked["candidate"], Value::Null);
        assert_eq!(checked["checked_at"], Value::Null);
        for _ in 0..2 {
            assert_eq!(send(&api, "/accept", current.to_string(), StatusCode::OK).await, checked);
        }
        for pair in [
            json!({"revision":revision, "digest":"0".repeat(64)}),
            json!({"revision":revision + 1, "digest":current["digest"]}),
        ] {
            let conflict = send(&api, "/accept", pair.to_string(), StatusCode::CONFLICT).await;
            assert_eq!(conflict["code"], "catalogue_changed");
        }
        let rollback = send(&api, "/rollback", String::new(), StatusCode::CONFLICT).await;
        assert_eq!(rollback["code"], "no_rollback");
        assert_eq!(send(&api, "", String::new(), StatusCode::OK).await, checked);
        assert!(!root.join("components/1").try_exists().unwrap());
        assert!(!root.join("models/active.json").try_exists().unwrap());
    }
}
