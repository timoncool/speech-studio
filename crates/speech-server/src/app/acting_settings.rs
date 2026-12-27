use super::{agent, guard, refuse};
use crate::AppState;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(super) const LIMIT: usize = 1024;
const FILE: &str = "acting.json";

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Modes {
    pub(crate) m1: bool,
    pub(crate) m2: bool,
}

impl Modes {
    const SUPPORTED: Self = Self { m1: true, m2: false };

    fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > LIMIT || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err("acting_invalid");
        }
        let modes: Self = serde_json::from_slice(bytes).map_err(|_| "acting_invalid")?;
        if (modes.m1 && !Self::SUPPORTED.m1) || (modes.m2 && !Self::SUPPORTED.m2) {
            return Err("acting_unsupported");
        }
        Ok(modes)
    }
}

pub(crate) struct Settings {
    path: PathBuf,
    current: Modes,
    pending: Mutex<Result<Modes, &'static str>>,
}

impl Settings {
    pub(super) fn open(workspace: &Path) -> Self {
        // Export destinations cannot enter the workspace, and a file here is not a project directory.
        let path = workspace.join(FILE);
        let loaded = match std::fs::File::open(&path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)
                    .map_err(|_| "acting_read")
                    .and_then(|_| Modes::parse(&bytes))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Modes::default()),
            Err(_) => Err("acting_read"),
        };
        let current = match loaded {
            Ok(modes) => modes,
            Err(code) => {
                tracing::error!("acting settings disabled: {code}");
                Modes::default()
            }
        };
        Self { path, current, pending: Mutex::new(loaded) }
    }

    pub(crate) fn current(&self) -> Modes {
        self.current
    }

    fn snapshot(&self, update: Option<Modes>) -> Result<Value, &'static str> {
        let mut pending = self.pending.lock().map_err(|_| "acting_unavailable")?;
        let mut next = (*pending)?;
        if let Some(choice) = update {
            let bytes = serde_json::to_vec(&choice).map_err(|_| "acting_write")?;
            crate::platform::fs::write_atomic(&self.path, &bytes).map_err(|_| "acting_write")?;
            *pending = Ok(choice);
            next = choice;
        }
        Ok(json!({
            "supported": Modes::SUPPORTED,
            "current": self.current(),
            "pending": next,
            "restart_required": self.current != next
        }))
    }
}

// Only an in-process request can carry this extension.
#[derive(Clone)]
struct AuthorWindow(u16);

pub(super) fn author_request(port: u16, update: Option<Value>) -> Request {
    let mut request = axum::http::Request::builder()
        .uri("/settings/acting")
        .extension(AuthorWindow(port))
        .header(header::HOST, format!("127.0.0.1:{port}"))
        .header(header::ORIGIN, format!("http://127.0.0.1:{port}"))
        .header("x-speech-window", "main");
    let body = match update {
        Some(value) => {
            request = request.method(Method::PUT).header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    request.body(body).expect("fixed acting request")
}

pub(super) async fn author_only(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let single = |name: &'static str, expected: &str| {
        let mut values = headers.get_all(name).iter();
        values.next().is_some_and(|v| v == expected) && values.next().is_none()
    };
    let trusted = request.extensions().get::<AuthorWindow>().is_some_and(|AuthorWindow(port)| {
        single("host", &format!("127.0.0.1:{port}"))
            && single("origin", &format!("http://127.0.0.1:{port}"))
            && single("x-speech-window", "main")
    });
    let mut response = if agent::by_agent(headers) || !guard::local_origin(headers) || !trusted {
        refuse(StatusCode::FORBIDDEN, "acting_window_only", "window")
    } else {
        next.run(request).await
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) async fn get(State(state): State<AppState>) -> Response {
    respond(state, None).await
}

pub(super) async fn put(State(state): State<AppState>, body: Result<Bytes, axum::extract::rejection::BytesRejection>) -> Response {
    let body = match body {
        Ok(bytes) => bytes,
        Err(error) => return refuse(error.status(), "acting_invalid", "settings"),
    };
    let choice = match Modes::parse(&body) {
        Ok(choice) => choice,
        Err(code) => return refuse(StatusCode::BAD_REQUEST, code, "settings"),
    };
    respond(state, Some(choice)).await
}

async fn respond(state: AppState, update: Option<Modes>) -> Response {
    match tokio::task::spawn_blocking(move || state.acting.snapshot(update)).await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(code)) => refuse(StatusCode::SERVICE_UNAVAILABLE, code, "settings"),
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "acting_unavailable", "settings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use tower::ServiceExt;

    fn choice(enabled: bool) -> Value {
        json!({"m1":enabled,"m2":false})
    }

    async fn send(api: &Router, request: Request, expected: StatusCode) -> Value {
        let response = api.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn agent_with_window_is_denied() {
        if !crate::mcp::isolated_test("app::acting_settings::tests::agent_with_window_is_denied") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let api = crate::build_router(AppState::new(root.path()));
        for update in [None, Some(choice(true))] {
            let mut request = author_request(8797, update);
            request.headers_mut().insert("x-speech-agent", "agent".parse().unwrap());
            let denied = send(&api, request, StatusCode::FORBIDDEN).await;
            assert_eq!(denied, json!({"error":"acting_window_only","detail":"window"}));
        }
        let snapshot = send(&api, author_request(8797, None), StatusCode::OK).await;
        assert_eq!(snapshot["pending"], choice(false));
        assert!(!root.path().join("workspace").join(FILE).exists());
    }

    #[tokio::test]
    async fn web_live_mcp_and_spoof() {
        if !crate::mcp::isolated_test("app::acting_settings::tests::web_live_mcp_and_spoof") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let api = crate::build_router(AppState::new(root.path()));
        for update in [None, Some(choice(true))] {
            for client in ["web", "live", "mcp", "spoof", "foreign"] {
                let mut request = author_request(8797, update.clone());
                if client != "foreign" && client != "live" {
                    request.extensions_mut().remove::<AuthorWindow>();
                }
                let headers = request.headers_mut();
                match client {
                    "web" => { headers.remove("x-speech-window"); }
                    "live" => { headers.insert("x-speech-window", "live".parse().unwrap()); }
                    "mcp" => {
                        headers.remove("x-speech-window");
                        headers.insert("x-speech-agent", "mcp".parse().unwrap());
                    }
                    "spoof" => { headers.insert("x-speech-desktop", "true".parse().unwrap()); }
                    "foreign" => { headers.append(header::ORIGIN, "https://example.org".parse().unwrap()); }
                    _ => unreachable!(),
                }
                let denied = send(&api, request, StatusCode::FORBIDDEN).await;
                assert_eq!(denied, json!({"error":"acting_window_only","detail":"window"}));
            }
        }
        assert!(!root.path().join("workspace").join(FILE).exists());
        assert_eq!(send(&api, author_request(8797, None), StatusCode::OK).await["pending"], choice(false));
    }

    #[tokio::test]
    async fn pending_until_restart() {
        if !crate::mcp::isolated_test("app::acting_settings::tests::pending_until_restart") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let other_root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let other = AppState::new(other_root.path());
        super::super::service::record_port(8797);
        let api = crate::build_router(state.clone());
        let initial = super::super::service::author_acting_settings(None).await.unwrap();
        assert_eq!(initial, json!({
            "supported":choice(true), "current":choice(false), "pending":choice(false), "restart_required":false
        }));
        assert!(!state.workspace.join(FILE).exists());
        for enabled in [true, true, false, true] {
            let value = super::super::service::author_acting_settings(Some(choice(enabled))).await.unwrap();
            assert_eq!(value["current"], choice(false));
            assert_eq!(value["pending"], choice(enabled));
            assert_eq!(value["restart_required"], enabled);
            assert_eq!(state.acting.snapshot(None).unwrap(), value);
            assert_eq!(other.acting.snapshot(None).unwrap(), initial);
        }
        for bad in [json!({}), json!([true,false]), json!({"m1":1,"m2":false}),
                    json!({"m1":false,"m2":false,"desktop":true}), json!({"m1":true,"m2":true})] {
            let error = send(&api, author_request(8797, Some(bad)), StatusCode::BAD_REQUEST).await;
            assert!(matches!(error["error"].as_str(), Some("acting_invalid" | "acting_unsupported")));
        }
        let restarted = AppState::new(root.path());
        assert!(restarted.acting.current().m1);
        assert!(!restarted.acting.current().m2);
        assert_eq!(restarted.acting.snapshot(None).unwrap()["restart_required"], false);
        assert!(!state.acting.current().m1);
        assert_eq!(state.acting.snapshot(None).unwrap()["pending"], choice(true));
        assert_eq!(AppState::new(other_root.path()).acting.snapshot(None).unwrap(), initial);
    }

    #[tokio::test]
    async fn repeated_put_restores_protected_preference() {
        if !crate::mcp::isolated_test("app::acting_settings::tests::repeated_put_restores_protected_preference") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let path = state.workspace.join(FILE);
        let api = crate::build_router(state);
        let enable = || author_request(8797, Some(choice(true)));
        let saved = send(&api, enable(), StatusCode::OK).await;
        assert!(path.is_file());
        assert!(!root.path().join(FILE).exists());

        std::fs::remove_file(&path).unwrap();
        assert_eq!(send(&api, enable(), StatusCode::OK).await, saved);
        assert!(AppState::new(root.path()).acting.current().m1);

        std::fs::write(&path, choice(false).to_string()).unwrap();
        assert_eq!(send(&api, enable(), StatusCode::OK).await, saved);
        assert!(AppState::new(root.path()).acting.current().m1);
    }

    #[tokio::test]
    async fn read_and_write_fail_closed() {
        if !crate::mcp::isolated_test("app::acting_settings::tests::read_and_write_fail_closed") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let path = state.workspace.join(FILE);
        let api = crate::build_router(state);
        let saved = send(&api, author_request(8797, Some(choice(true))), StatusCode::OK).await;
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let repeated = send(&api, author_request(8797, Some(choice(true))), StatusCode::SERVICE_UNAVAILABLE).await;
        assert_eq!(repeated, json!({"error":"acting_write","detail":"settings"}));
        let failed = send(&api, author_request(8797, Some(choice(false))), StatusCode::SERVICE_UNAVAILABLE).await;
        assert_eq!(failed, json!({"error":"acting_write","detail":"settings"}));
        assert_eq!(send(&api, author_request(8797, None), StatusCode::OK).await, saved);
        let broken = AppState::new(root.path());
        assert!(!broken.acting.current().m1 && !broken.acting.current().m2);
        assert_eq!(broken.acting.snapshot(None).unwrap_err(), "acting_read");
        std::fs::remove_dir(&path).unwrap();
        for (data, code) in [("{", "acting_invalid"), (r#"{"m1":true,"m2":true}"#, "acting_unsupported")] {
            std::fs::write(&path, data).unwrap();
            let state = AppState::new(root.path());
            assert!(!state.acting.current().m1 && !state.acting.current().m2);
            let api = crate::build_router(state);
            for update in [None, Some(choice(true))] {
                let error = send(&api, author_request(8797, update), StatusCode::SERVICE_UNAVAILABLE).await;
                assert_eq!(error, json!({"error":code,"detail":"settings"}));
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
        }
    }
}
